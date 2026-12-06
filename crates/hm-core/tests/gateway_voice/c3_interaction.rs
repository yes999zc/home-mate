//! C3 interaction batch (2026-12) over the real gateway wire:
//! - the `device_audio_put` v2 branch with a CONNECTED v2 gateway (#344 audit F2);
//! - the held-pause ledger: `shortcut_held` → `shortcut_confirmed` /
//!   `shortcut_unconfirmed` (contract v0.33, zero coverage until now);
//! - gateway-DECLARED `class: "shortcut"` / `"retreat"` end to end (only
//!   `"wake"` was wire-tested before);
//! - the `/mode` `mic.vad.endpoint` JSON surface (kind / fallback keys);
//! - the E-4.4 filler/answer split (a bare answer after the assistant's own
//!   question reaches the model; without a question it is still dropped);
//! - the media-period wake slice (per-device switch): media keeps playing,
//!   no spoken ack, the bounded slice closes the session.

use super::*;

// --- shared helpers -----------------------------------------------------------

fn v2_hello() -> GatewayFrame {
    GatewayFrame::Hello {
        protocol: 2,
        min_protocol: 0,
        supported_versions: vec![0, 2],
        gateway: "fake-gateway 0.2.0".into(),
        gateway_version: "0.2.0".into(),
        devices: vec![HelloDevice {
            stable_id: "dot2-d".into(),
            model: "AEOBC".into(),
            firmware: Some("0.2.0".into()),
            capabilities: vec![
                "wake_event".into(),
                "text_in".into(),
                "audio_out".into(),
                "volume".into(),
                "stop".into(),
                "config_apply_v2".into(),
                "config_block_audio_eq".into(),
            ],
            audio_profile: "fireos_builtin_speaker".into(),
            wifi_ssid: None,
            default_kws_threshold: None,
            default_kws_score: None,
        }],
        aec_tail_ms: None,
        profile_version: None,
        auth_token: None,
    }
}

/// Answer the whole v2 config handshake on the wire (ConfigStateGet →
/// ConfigValidate → ConfigApply), recording every `ConfigApply` the core
/// sends so a test can assert what actually left.
async fn answer_v2_config_flow(
    gw: Arc<FakeGateway>,
    applies: Arc<std::sync::Mutex<Vec<(hm_core::gateway::ConfigBlock, Value)>>>,
    stop: Arc<AtomicBool>,
) {
    loop {
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let f = match tokio::time::timeout(Duration::from_millis(500), gw.recv()).await {
            Ok(f) => f,
            Err(_) => continue,
        };
        match f {
            CoreFrame::ConfigStateGet { request_id, device } => {
                gw.send(&GatewayFrame::ConfigState {
                    request_id: Some(request_id),
                    device,
                    gateway_boot_id: Some("boot-1".into()),
                    state_revision: Some(1),
                    capability_fingerprint: None,
                    blocks: vec![],
                    ts: 100,
                })
                .await;
            }
            CoreFrame::ConfigValidate {
                request_id,
                device,
                block,
                schema_version,
                block_hash,
                ..
            } => {
                gw.send(&GatewayFrame::ConfigValidated {
                    request_id,
                    device,
                    block,
                    schema_version,
                    block_hash,
                    ok: true,
                    supported: true,
                    blockers: Vec::new(),
                    state: hm_core::gateway::ConfigReceiptStatus::Validated,
                    reason: None,
                    retryable: false,
                    gateway_boot_id: Some("boot-1".into()),
                    state_revision: Some(1),
                    capability_fingerprint: None,
                    evidence: None,
                    ts: 101,
                })
                .await;
            }
            CoreFrame::ConfigApply {
                device,
                core_node_id,
                data_epoch,
                application_id,
                operation_id,
                desired_revision,
                block_generation,
                block,
                schema_version,
                block_hash,
                values,
                ..
            } => {
                applies.lock().unwrap().push((block, values.clone()));
                gw.send(&GatewayFrame::ConfigReceipt {
                    device,
                    core_node_id,
                    gateway_boot_id: Some("boot-1".into()),
                    operation_id,
                    application_id,
                    data_epoch,
                    desired_revision,
                    block_generation,
                    block,
                    schema_version,
                    block_hash,
                    state_revision: Some(1),
                    state: hm_core::gateway::ConfigReceiptStatus::Active,
                    reason: None,
                    persisted_hash: Some("h".into()),
                    active_hash: Some("h".into()),
                    active_values: Some(values),
                    evidence: None,
                    retryable: false,
                    ts: 102,
                })
                .await;
            }
            _ => {}
        }
    }
}

async fn start_media(_llm: FakeLlm) -> (String, Arc<AppState>, Arc<FakeGateway>, String) {
    let llm = FakeLlm::new(vec![
        Scripted::Calls {
            calls: vec![("music.search".into(), r#"{"query":"晚风"}"#.into())],
        },
        Scripted::Calls {
            calls: vec![(
                "music.play".into(),
                r#"{"source":"library","id":"t01"}"#.into(),
            )],
        },
        Scripted::Text {
            chunks: vec!["放上了。".into()],
        },
    ]);
    let (base, state, gw, _music) = spawn_app_with_gateway_media(llm).await;
    explicit_request(&state, &gw, 1, "放第一名的歌").await;
    let (media_id, _) = gw.until_media_play().await;
    let (answer_id, _) = gw.until_any_voice_play().await;
    gw.confirm_play(&answer_id).await;
    gw.send(&GatewayFrame::PlayFinished {
        device: "dot2-d".into(),
        task_id: answer_id,
        played_ms: 500,
        ts: hm_core::id::now_ms(),
        consumed_ms: None,
        progress_basis: None,
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        state.music.sessions_json()["dot2-d"]["state"],
        "playing",
        "media must be playing before the interaction"
    );
    (base, state, gw, media_id)
}

async fn mode_via_http(base: &str) -> Value {
    reqwest::get(format!("{base}/api/v0/mode"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

// --- 6a: device_audio_put v2 branch (#344 audit F2) ---------------------------

/// The per-device tone save takes the `config_apply_v2` branch when the
/// device's gateway advertises it: the answer is honest (`applied` only after
/// the gateway's Active receipt), the v2 apply values ride the wire, and the
/// legacy `CoreFrame::AudioEq` frame never does.
#[tokio::test]
async fn device_audio_put_v2_branch_applies_over_a_connected_v2_gateway() {
    let llm = FakeLlm::new(vec![]);
    let (base, _state, gw) = spawn_app_with_gateway_hello(llm, v2_hello()).await;
    let applies: Arc<std::sync::Mutex<Vec<(hm_core::gateway::ConfigBlock, Value)>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let answerer = tokio::spawn(answer_v2_config_flow(
        gw.clone(),
        applies.clone(),
        stop.clone(),
    ));

    let put: Value = reqwest::Client::new()
        .put(format!("{base}/api/v0/devices/dot2-d/audio"))
        .json(&json!({ "curve": "off", "bands": [] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(put["state"], "applied", "{put}");
    assert_eq!(put["sent"], json!(["dot2-d"]), "{put}");
    assert_eq!(put["has_override"], true, "{put}");
    assert_eq!(
        put["receipt"]["state"], "active",
        "the v2 branch must surface the gateway receipt: {put}"
    );
    assert_eq!(put["audio_eq"]["curve"], "off", "{put}");

    // The v2 apply values carried the override on the wire.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let hit = applies.lock().unwrap().iter().any(|(b, v)| {
            *b == hm_core::gateway::ConfigBlock::AudioEq && v["curve"] == json!("off")
        });
        if hit {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no ConfigApply with the override curve reached the gateway: {:?}",
            applies.lock().unwrap()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // The GET names the override and the v2 receipt.
    let got: Value = reqwest::get(format!("{base}/api/v0/devices/dot2-d/audio"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(got["has_override"], true, "{got}");
    assert_eq!(got["source"], "device");

    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    answerer.abort();
}

// --- 6b: shortcut_held → shortcut_confirmed / shortcut_unconfirmed ------------

/// A pause the spotter heard during media while the echo path was unreliable
/// is HELD: nothing executes until the ASR transcript of the same audio ends
/// with the same word. The transcript confirms it (media pauses, ledger says
/// so); a hold nobody confirms expires unconfirmed with the media still
/// playing (contract v0.33).
#[tokio::test]
async fn held_pause_confirms_from_the_transcript_and_an_unconfirmed_hold_expires() {
    // The ASR harness: the confirming word arrives the way it does in the
    // room — as the transcript of the same audio (a TEXT utterance would run
    // the raw-utterance reflex path, not the held-shortcut confirm).
    let llm = FakeLlm::new(vec![
        Scripted::Calls {
            calls: vec![("music.search".into(), r#"{"query":"晚风"}"#.into())],
        },
        Scripted::Calls {
            calls: vec![(
                "music.play".into(),
                r#"{"source":"library","id":"t01"}"#.into(),
            )],
        },
        Scripted::Text {
            chunks: vec!["放上了。".into()],
        },
    ]);
    let (base, state, gw, _music) = spawn_app_with_gateway_media_asr(
        llm,
        Arc::new(FakeAsr {
            reply: "暂停播放".into(),
        }),
    )
    .await;
    explicit_request(&state, &gw, 1, "放第一名的歌").await;
    let (media_id, _) = gw.until_media_play().await;
    let (answer_id, _) = gw.until_any_voice_play().await;
    gw.confirm_play(&answer_id).await;
    gw.send(&GatewayFrame::PlayFinished {
        device: "dot2-d".into(),
        task_id: answer_id,
        played_ms: 500,
        ts: hm_core::id::now_ms(),
        consumed_ms: None,
        progress_basis: None,
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        state.music.sessions_json()["dot2-d"]["state"],
        "playing",
        "media must be playing before the interaction"
    );

    // The gateway reports its echo path degraded: its word alone may not pause.
    send_echo_health(&gw, "dot2-d", "degraded").await;

    // 1) The spotter fires 暂停播放 during media → HELD, nothing executes.
    let (_, ignored_before) = reflex_word_hits(&state, "暂停播放");
    send_keyword_classed(&gw, 2, "暂停播放", false, Some("shortcut")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        state.music.sessions_json()["dot2-d"]["state"],
        "playing",
        "a held pause must not stop the media"
    );
    let log = state.voice.recent(100);
    assert!(
        log.iter().any(|e| e["kind"] == "shortcut_held"
            && e["keyword"] == "暂停播放"
            && e["echo_health"] == "degraded"),
        "the hold must be recorded: {log:?}"
    );
    let ledger = mode_via_http(&base).await["devices"][0]["kws"]["held_pauses"].clone();
    assert_eq!(ledger["held"], 1, "{ledger}");
    assert_eq!(ledger["pending"], true, "{ledger}");

    // 2) The ASR transcript of the same audio confirms it → the pause runs.
    feed_one_segment(&gw, 10).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let stopped = loop {
        match tokio::time::timeout_at(deadline, gw.recv()).await {
            Ok(CoreFrame::Stop { task_id, .. }) if task_id == media_id => break true,
            Ok(_) => continue,
            Err(_) => panic!("the confirmed pause must stop the media play"),
        }
    };
    assert!(stopped, "the stop must target the media play");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let log = state.voice.recent(100);
    assert!(
        log.iter().any(|e| e["kind"] == "shortcut_confirmed"
            && e["keyword"] == "暂停播放"
            && e["via"] == "transcript"),
        "the confirmation must be recorded: {log:?}"
    );

    // 3) Media again, hold again — but this time NO transcript follows: the
    //    4 s confirm window expires and the sweep closes the hold unconfirmed,
    //    with the media still playing.
    let ctx = || ToolCtx::new("T-c3b", "C-c3b", Arc::new(AtomicBool::new(false)));
    let resumed = {
        let state = state.clone();
        let handle = tokio::spawn(async move {
            state
                .registry
                .call(
                    "music.control",
                    serde_json::json!({ "action": "resume" }),
                    &ctx(),
                )
                .await
        });
        let (next_id, _) = gw.until_media_play().await;
        gw.confirm_play(&next_id).await;
        handle.await.unwrap()
    };
    assert_eq!(resumed.status, ToolStatus::Completed, "{resumed:?}");
    send_keyword_classed(&gw, 4, "暂停播放", false, Some("shortcut")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let ledger = mode_via_http(&base).await["devices"][0]["kws"]["held_pauses"].clone();
    assert_eq!(ledger["held"], 2, "{ledger}");
    assert_eq!(ledger["pending"], true, "{ledger}");

    // The ticker sweeps pending holds every second past the 4 s window.
    tokio::time::sleep(Duration::from_millis(5_400)).await;
    let ledger = mode_via_http(&base).await["devices"][0]["kws"]["held_pauses"].clone();
    assert_eq!(ledger["confirmed"], 1, "{ledger}");
    assert_eq!(ledger["unconfirmed"], 1, "{ledger}");
    assert_eq!(ledger["pending"], false, "{ledger}");
    assert_eq!(
        state.music.sessions_json()["dot2-d"]["state"],
        "playing",
        "an expired hold must have left the media playing"
    );
    let (_, ignored_after) = reflex_word_hits(&state, "暂停播放");
    assert!(
        ignored_after > ignored_before,
        "held/expired hits are accounted as not-executed"
    );
}

// --- 6c: gateway-declared shortcut / retreat classes over the wire ------------

/// A newer gateway declares what each word MEANS (`Keyword.class`). Only
/// `"wake"` was wire-tested before; these cover the other two classes end to
/// end: `shortcut` executes the pause, `retreat` closes the session, and the
/// core's per-class ledger says the facts came from the gateway.
#[tokio::test]
async fn gateway_declared_shortcut_and_retreat_classes_execute_over_the_wire() {
    let (base, state, gw, media_id) = start_media(FakeLlm::new(vec![])).await;
    let mode = mode_via_http(&base).await;
    let class_before = mode["devices"][0]["kws"]["class"].clone();

    // 1) `class: "shortcut"` — the pause executes without any echo doubt.
    send_keyword_classed(&gw, 2, "暂停播放", false, Some("shortcut")).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let stopped = loop {
        match tokio::time::timeout_at(deadline, gw.recv()).await {
            Ok(CoreFrame::Stop { task_id, .. }) => break task_id == media_id,
            Ok(_) => continue,
            Err(_) => panic!("a declared shortcut pause must stop the media"),
        }
    };
    assert!(stopped);
    let log = state.voice.recent(100);
    assert!(
        log.iter()
            .any(|e| e["kind"] == "reflex_pause" && e["via"] == "keyword"),
        "the shortcut class must run the pause reflex: {log:?}"
    );

    // 2) `class: "wake"` opens the session over the paused media.
    send_keyword_classed(&gw, 3, "你好小瑞", false, Some("wake")).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let session = mode_via_http(&base).await["devices"][0]["session"]["state"].clone();
    assert_eq!(
        session, "listening",
        "the declared wake must open the session"
    );

    // 3) `class: "retreat"` closes it.
    send_keyword_classed(&gw, 4, "退下", false, Some("retreat")).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let mode = mode_via_http(&base).await;
        if mode["devices"][0]["session"]["state"] == "idle" {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the declared retreat must close the session: {mode}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let log = state.voice.recent(100);
    assert!(
        log.iter()
            .any(|e| e["kind"] == "reflex_retreat" && e["via"] == "keyword"),
        "the retreat class must run the retreat reflex: {log:?}"
    );

    // 4) The per-class ledger says the classes came from the gateway.
    let mode = mode_via_http(&base).await;
    let class = mode["devices"][0]["kws"]["class"].clone();
    let shortcut_now = class["shortcut"].as_u64().unwrap_or(0);
    let retreat_now = class["retreat"].as_u64().unwrap_or(0);
    let shortcut_before = class_before["shortcut"].as_u64().unwrap_or(0);
    let retreat_before = class_before["retreat"].as_u64().unwrap_or(0);
    assert!(
        shortcut_now > shortcut_before,
        "the shortcut class must be counted: {class}"
    );
    assert!(
        retreat_now > retreat_before,
        "the retreat class must be counted: {class}"
    );
    assert!(
        class["from_gateway"].as_u64().unwrap_or(0) >= 3,
        "all three hits carried a gateway class: {class}"
    );
}

// --- 6d: /mode mic.vad.endpoint JSON surface ----------------------------------

/// Contract v0.13: the endpoint detector is visible in `/mode` as
/// `devices[].mic.vad.endpoint`. The audit carried this surface test: the
/// object always carries `kind` (which detector decides) and `fallback`
/// (why it is NOT the neural detector), plus the model provenance.
#[tokio::test]
async fn mode_mic_vad_endpoint_surface_carries_kind_and_fallback_keys() {
    let (_base, _state, _gw) = spawn_app_with_gateway(FakeLlm::new(vec![])).await;
    let mode = mode_via_http(&_base).await;
    let endpoint = &mode["devices"][0]["mic"]["vad"]["endpoint"];
    assert!(
        endpoint.is_object(),
        "mic.vad.endpoint must be an object: {}",
        mode["devices"][0]["mic"]["vad"]
    );
    let kind = endpoint["kind"].as_str().unwrap_or_default();
    assert!(
        matches!(kind, "silero" | "energy" | "gateway_vad"),
        "endpoint.kind must name a real detector: {endpoint}"
    );
    assert!(
        endpoint.as_object().unwrap().contains_key("fallback"),
        "endpoint.fallback must be present (null = the primary detector is healthy): {endpoint}"
    );
    assert!(
        endpoint.as_object().unwrap().contains_key("stats"),
        "endpoint.stats must be present (null without a live processor): {endpoint}"
    );
    assert!(
        endpoint.as_object().unwrap().contains_key("model"),
        "endpoint.model must name the model file (or its absence): {endpoint}"
    );
    assert!(
        endpoint.as_object().unwrap().contains_key("model_detail"),
        "endpoint.model_detail must say how the detector was chosen: {endpoint}"
    );
}

// --- E-4.4: the filler/answer split -------------------------------------------

/// The assistant's own answer ended with a question → the bare answer
/// 「好的。」 passes the filler gate and becomes a follow-up turn. Without a
/// question pending, the same utterance is still dropped (the dot2-d
/// "拜拜"→"是的。" guard keeps its teeth).
#[tokio::test]
async fn bare_answer_after_a_question_reaches_the_model_and_without_one_is_dropped() {
    let llm = FakeLlm::new(vec![
        Scripted::Text {
            chunks: vec!["要帮你切单曲循环吗？".into()],
        },
        Scripted::Text {
            chunks: vec!["好的，记下了。".into()],
        },
    ]);
    // The filler gate lives on the ASR-TRANSCRIPT path, so the answers arrive
    // the way a room produces them: real uplink audio, a scripted ASR client.
    let (asr, reply) = SwitchableAsr::new("给我放这首歌");
    let (_base, state, gw, _music) = spawn_app_with_gateway_media_asr(llm, Arc::new(asr)).await;

    // Wake over the wire, then speak: the leased transcript carries the
    // question and the turn answers with a question.
    let lease = state.voice.capture_lease("dot2-d");
    let origin = json!({"kind":"leased","lease":lease,
        "origin":{"kind":"text","input_id":hm_core::id::next("wake")}});
    gw.send_raw_json(
        json!({"type":"wake","device":"dot2-d","ts":hm_core::id::now_ms(),
        "seq":1,"origin":origin}),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    feed_one_segment(&gw, 10).await;
    let (q_id, q_play) = gw.until_any_voice_play().await;
    assert!(
        q_play.contains('？'),
        "the scripted answer must end with a question: {q_play}"
    );
    // The question finished playing: settle it like the device does, then
    // wait out the post-play tail-blind window before the next segment.
    tokio::time::sleep(Duration::from_millis(500)).await;
    gw.send(&GatewayFrame::PlayFinished {
        device: "dot2-d".into(),
        task_id: q_id,
        played_ms: 700,
        ts: hm_core::id::now_ms(),
        consumed_ms: None,
        progress_basis: None,
    })
    .await;
    tokio::time::sleep(Duration::from_millis(600)).await;

    // The bare answer — the transcript of the NEXT segment — must pass the
    // filler gate (the assistant's own answer ended with a question).
    *reply.lock().unwrap() = "好的。".into();
    feed_one_segment(&gw, 40).await;
    let (f_id, f_text) = gw.until_any_voice_play().await;
    assert!(
        f_text.contains("记下了"),
        "the bare answer must become a follow-up turn: {f_text}"
    );
    let log = state.voice.recent(100);
    assert!(
        !log.iter()
            .any(|e| e["kind"] == "mic_filler_ignored" && e["text"] == "好的。"),
        "a bare answer after the assistant's question must not be dropped: {log:?}"
    );
    // Settle the follow-up's audio before the last segment.
    tokio::time::sleep(Duration::from_millis(500)).await;
    gw.send(&GatewayFrame::PlayFinished {
        device: "dot2-d".into(),
        task_id: f_id,
        played_ms: 500,
        ts: hm_core::id::now_ms(),
        consumed_ms: None,
        progress_basis: None,
    })
    .await;
    tokio::time::sleep(Duration::from_millis(600)).await;

    // That answer did NOT end with a question: the same utterance is noise
    // again (the dot2-d "拜拜"→"是的。" guard keeps its teeth).
    feed_one_segment(&gw, 70).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let log = state.voice.recent(100);
    assert!(
        log.iter()
            .any(|e| e["kind"] == "mic_filler_ignored" && e["text"] == "好的。"),
        "without a pending question the bare answer is still noise: {log:?}"
    );
}

// --- C3: media-period wake slice (per-device switch, default OFF) -------------

/// With `media_wake_slice` ON, a wake during playback keeps the media playing
/// (the gateway ducks its own mix), answers with the LIGHT (no spoken TTS
/// play goes out), and the bounded slice closes the session when the
/// interaction is over — nothing to resume, nothing spoken over the music.
#[tokio::test]
async fn media_wake_slice_keeps_media_playing_and_skips_the_spoken_ack() {
    let (base, state, gw, _media_id) = start_media(FakeLlm::new(vec![])).await;
    let put: Value = reqwest::Client::new()
        .put(format!("{base}/api/v0/mode/dot2-d"))
        .json(&json!({ "media_wake_slice": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(put["media_wake_slice"], true, "{put}");

    let (_, ignored_before) = reflex_word_hits(&state, "你好小瑞");
    send_keyword_classed(&gw, 2, "你好小瑞", false, Some("wake")).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        state.music.sessions_json()["dot2-d"]["state"],
        "playing",
        "the slice must NOT hard-pause the media"
    );
    let log = state.voice.recent(100);
    assert!(
        !log.iter().any(|e| e["kind"] == "media_paused"),
        "no takeover pause may be recorded under the slice: {log:?}"
    );
    // Drain the wire (the assistant_state answer frame) and make sure no
    // spoken ack play went out.
    let frames = frames_within(&gw, Duration::from_millis(300)).await;
    assert!(
        !frames.iter().any(|f| matches!(
            f,
            CoreFrame::Play { channel: Some(c), .. } | CoreFrame::PlayBegin { channel: Some(c), .. }
                if c == "voice"
        )),
        "the slice must not answer with a spoken ack: {frames:?}"
    );
    let log = state.voice.recent(100);
    assert!(
        log.iter().any(|e| e["kind"] == "wake_ack_ducked_slice"),
        "the non-voice ack decision must be recorded: {log:?}"
    );
    assert!(
        log.iter()
            .any(|e| e["kind"] == "keyword_stop" && e["media_slice"] == true),
        "the slice mode must be visible on the keyword note: {log:?}"
    );
    let mode = mode_via_http(&base).await;
    assert_eq!(
        mode["devices"][0]["media_wake_slice"], true,
        "the per-device switch is visible in /mode"
    );
    assert_eq!(
        mode["media"]["dot2-d"]["state"], "playing",
        "the media keeps playing under the slice"
    );

    // The slice is BOUNDED: with no interaction arriving, the ticker closes
    // the session after MEDIA_WAKE_SLICE_MS (12 s) — the media unaffected.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(18);
    loop {
        let mode = mode_via_http(&base).await;
        if mode["devices"][0]["session"]["state"] == "idle" {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the media wake slice must close the session: {mode} JOURNAL {:?}",
            state
                .voice
                .recent(40)
                .iter()
                .map(|e| e["kind"].clone())
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let log = state.voice.recent(100);
    assert!(
        log.iter().any(|e| e["kind"] == "media_wake_slice_closed"),
        "the slice close must be recorded: {log:?}"
    );
    assert_eq!(
        state.music.sessions_json()["dot2-d"]["state"],
        "playing",
        "the media is still playing after the slice closed"
    );
    assert_eq!(
        mode_via_http(&base).await["media"]["dot2-d"]["state"],
        "playing"
    );
    let (_, ignored_after) = reflex_word_hits(&state, "你好小瑞");
    let _ = ignored_before + ignored_after;
}

// --- C3 audit carryovers: wake_unheard + takeover auto-resume on the wire -----
//
// The C3 audit advisories asked for real-gateway-wire coverage of the two
// headline behaviours this file's earlier tests only touched indirectly: the
// `wake_unheard` journal fact + cue for a keyword window that closed silent,
// and the takeover auto-resume of media a wake paused (and its muted variant).

/// Poll the shared wake-ack cache until the C3 cue phrase has a synthesized
/// WAV (the manifest is written by the core's own cue synthesizer; the
/// directory is shared per crate run).
async fn wait_wake_unheard_cue_ready() {
    let cache = std::path::Path::new("./data-test").join("assets/wake-acks");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(raw) = std::fs::read_to_string(cache.join("manifest.json")) {
            if let Ok(m) = serde_json::from_str::<Value>(&raw) {
                if m["files"]["没听清"].is_string() {
                    return;
                }
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the wake-unheard cue WAV must be pre-synthesized into the shared cache"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The event journal persists across crate runs AND is shared by the
/// parallel tests of this binary (same `./data-test`); the export names this
/// instance's `epoch`, so every poll matches on `core_epoch` too.
async fn voice_events_since(base: &str, since: u64) -> Value {
    let first: Value = reqwest::get(format!("{base}/api/v0/voice/events?since={since}&limit=1"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let epoch = first["epoch"].clone();
    reqwest::get(format!(
        "{base}/api/v0/voice/events?since={since}&since_epoch={epoch}&limit=2000"
    ))
    .await
    .unwrap()
    .json()
    .await
    .unwrap()
}

fn this_run_event<'a>(events: &'a Value, kind: &str, epoch: &Value) -> Option<&'a Value> {
    events["events"].as_array().and_then(|es| {
        es.iter()
            .find(|e| e["kind"] == kind && e["core_epoch"] == *epoch)
    })
}

/// Confirm one voice play so the session's voice-live fact clears and the
/// window can age out; the PlayFinished tells the core the audio finished.
async fn confirm_voice_play(gw: &Arc<FakeGateway>, play_id: &str) {
    gw.confirm_play(play_id).await;
    gw.send(&GatewayFrame::PlayFinished {
        device: "dot2-d".into(),
        task_id: play_id.to_string(),
        played_ms: 300,
        ts: hm_core::id::now_ms(),
        consumed_ms: None,
        progress_basis: None,
    })
    .await;
}

/// Best-effort: confirm whatever voice play (media-takeover ack, answer)
/// shows up within a few seconds. A silent idle wake plays NOTHING (the ack
/// is deferred to ASR confirmation by the 2026-11-13 owner decision), so the
/// bounded `until` below must never wrap the helper's own 5 s inner timeout —
/// callers only use it where a play is actually expected.
async fn confirm_next_voice_play_bounded(gw: &Arc<FakeGateway>) -> bool {
    let next = tokio::time::timeout(Duration::from_secs(6), gw.until_any_voice_play()).await;
    match next {
        Ok((play_id, _)) => {
            confirm_voice_play(gw, &play_id).await;
            true
        }
        Err(_) => false,
    }
}

async fn shorten_window(base: &str, ms: u64) {
    let put: Value = reqwest::Client::new()
        .put(format!("{base}/api/v0/mode/dot2-d"))
        .json(&json!({ "follow_window_ms": ms }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(put["follow_window_ms"], ms, "{put}");
}

/// The keyword wake heard nothing and the window closed by timeout: the
/// journal names the silence (`wake_unheard`) and the one short local cue
/// plays — the R1 "total silence" incident, wired end to end.
#[tokio::test]
async fn wake_unheard_is_recorded_and_cued_when_a_keyword_window_closes_silent() {
    let (base, state, gw, _music) = spawn_app_with_gateway_media_asr(
        FakeLlm::new(vec![]),
        Arc::new(FakeAsr {
            reply: "今天天气怎么样".into(),
        }),
    )
    .await;
    // Cue + ack WAVs synthesize per app instance (the manifest records the
    // TTS identity), so trigger this instance's synthesis before arming.
    state.voice.synthesize_wake_acks(false).await;
    wait_wake_unheard_cue_ready().await;
    shorten_window(&base, 5_000).await;
    // The event journal persists across crate runs; scope the export to
    // this test's window so the poll reads THIS run's events only.
    let since = hm_core::id::now_ms();

    send_keyword_classed(&gw, 2, "你好小瑞", false, Some("wake")).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    // NO ack here by design: a plain idle wake defers its ack to ASR
    // confirmation (2026-11-13 owner decision), and no segment ever comes.
    // The window therefore ages out from the wake activity alone.

    // The window closes with zero ASR: the journal must name the silence.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let events = voice_events_since(&base, since).await;
        let epoch = events["epoch"].clone();
        let hit = this_run_event(&events, "wake_unheard", &epoch).is_some();
        if hit {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no wake_unheard event within the closed window: {events} JOURNAL {:?}",
            state
                .voice
                .recent(40)
                .iter()
                .map(|e| e["kind"].clone())
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(400)).await;
    }

    // The event names the reason and the cue decision; the cue itself is a
    // local pre-synthesized play, never a cloud TTS answer.
    let events = voice_events_since(&base, since).await;
    let epoch = events["epoch"].clone();
    let event = this_run_event(&events, "wake_unheard", &epoch).unwrap();
    assert_eq!(
        event["reason"], "keyword_window_closed_without_asr_segment",
        "{event}"
    );
    assert_eq!(event["cue"], true, "{event}");
    // Collect the wire for the cue's one-shot play (a whole-Play speak frame
    // or a streamed PlayBegin; `until` would panic on its own 5 s inner
    // deadline, so drain instead).
    let frames = frames_within(&gw, Duration::from_secs(8)).await;
    assert!(
        frames.iter().any(|f| matches!(
            f,
            CoreFrame::Play { content_ref, .. } if content_ref == "ack:没听清"
        ) || matches!(
            f,
            CoreFrame::PlayBegin { content_ref, .. } if content_ref == "ack:没听清"
        )),
        "the wake-unheard cue play must reach the gateway after the close:          frames {:?} JOURNAL {:?}",
        frames,
        state
            .voice
            .recent(30)
            .iter()
            .filter(|e| {
                e["kind"].as_str().unwrap_or("").contains("cue") || e["kind"] == "wake_unheard"
            })
            .collect::<Vec<_>>()
    );
}

/// The variant: a real ASR segment consumes the wake's unheard-clock, so the
/// same timeout close records NO wake_unheard (and plays no cue).
#[tokio::test]
async fn a_real_asr_segment_consumes_the_wake_unheard_clock() {
    let (base, state, gw, _music) = spawn_app_with_gateway_media_asr(
        FakeLlm::new(vec![Scripted::Text {
            chunks: vec!["我在。".into()],
        }]),
        Arc::new(FakeAsr {
            reply: "今天天气怎么样".into(),
        }),
    )
    .await;
    // Cue + ack WAVs synthesize per app instance; make them ready up front.
    let _ = state.voice.synthesize_wake_acks(false).await;
    wait_wake_unheard_cue_ready().await;
    shorten_window(&base, 5_000).await;
    let since = hm_core::id::now_ms();

    send_keyword_classed(&gw, 2, "你好小瑞", false, Some("wake")).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    // No ack before the segment: an idle wake defers it to ASR confirmation.

    // Real speech: the segment forms, ASR runs, the clock is consumed.
    feed_one_segment(&gw, 10).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    // The ASR-confirmed wake ack and/or the answer play here; finishing it
    // lets the session end instead of waiting on voice-live.
    confirm_next_voice_play_bounded(&gw).await;

    // The window still closes (timeout or the fresh-node answer close), but
    // the journal must NOT name a wake_unheard, and no cue may play.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let mode = mode_via_http(&base).await;
        if mode["devices"][0]["session"]["state"] == "idle" {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session must close after the answered turn: {mode}"
        );
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    let events = voice_events_since(&base, since).await;
    let epoch = events["epoch"].clone();
    assert!(
        this_run_event(&events, "wake_unheard", &epoch).is_none(),
        "a consumed clock must not record wake_unheard: {events}"
    );
}

/// Takeover auto-resume on the wire: with the media wake slice OFF (the
/// default), a wake during playback hard-pauses the media as a TAKEOVER; the
/// device confirms the stop, and when the interaction window then closes
/// cleanly the same track resumes as a fresh media play.
#[tokio::test]
async fn takeover_wake_auto_resumes_media_when_the_window_closes() {
    let (base, state, gw, media_id) = start_media(FakeLlm::new(vec![])).await;
    // The takeover wake answers with the spoken ack; its WAVs are per
    // instance, so synthesize before the interaction.
    state.voice.synthesize_wake_acks(false).await;
    shorten_window(&base, 5_000).await;

    send_keyword_classed(&gw, 2, "你好小瑞", false, Some("wake")).await;
    // The takeover Stop goes south; a real speaker confirms the stop.
    let stop = tokio::time::timeout(Duration::from_secs(5), async {
        gw.until(|f| matches!(f, CoreFrame::Stop { task_id, .. } if task_id == &media_id))
            .await
    })
    .await;
    let CoreFrame::Stop { task_id, .. } = stop.expect("the takeover must stop the media") else {
        unreachable!()
    };
    gw.send(&GatewayFrame::StopReceipt {
        task_id,
        stage: "device_confirmed".into(),
        played_ms: Some(300),
        consumed_ms: None,
        progress_basis: None,
        detail: None,
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        state.music.sessions_json()["dot2-d"]["state"],
        "paused",
        "the wake must hard-pause the media (slice OFF is the default)"
    );
    let log = state.voice.recent(100);
    assert!(
        log.iter().any(|e| e["kind"] == "media_paused"),
        "the takeover pause must be recorded: {log:?}"
    );
    confirm_next_voice_play_bounded(&gw).await;

    // The window closes with nothing said: the takeover pause is consumed and
    // the media resumes as a fresh media play on the wire. The resume lands
    // one sweep tick after the 5 s window, so poll bounded drains instead of
    // the helpers' 5 s-bounded `until`.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut resumed_id = None;
    while resumed_id.is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the closed window must auto-resume the media; sessions {:?} JOURNAL {:?}",
            state.music.sessions_json(),
            state
                .voice
                .recent(30)
                .iter()
                .map(|e| e["kind"].clone())
                .collect::<Vec<_>>()
        );
        for f in frames_within(&gw, Duration::from_millis(1_500)).await {
            if let CoreFrame::Play {
                task_id,
                channel: Some(c),
                ..
            }
            | CoreFrame::PlayBegin {
                task_id,
                channel: Some(c),
                ..
            } = f
            {
                if c == "media" {
                    resumed_id = Some(task_id);
                    break;
                }
            }
        }
    }
    gw.confirm_play(resumed_id.as_ref().unwrap()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        state.music.sessions_json()["dot2-d"]["state"],
        "playing",
        "the media must be playing again after the resume"
    );
    let log = state.voice.recent(100);
    assert!(
        log.iter()
            .any(|e| e["kind"] == "media_takeover_auto_resumed"
                && e["why"] == "follow_window_closed"),
        "the auto-resume must be recorded with its reason: {log:?}"
    );
}

/// The variant: a MUTED device must not be answered by an auto-resume — the
/// closed window leaves its paused media alone.
#[tokio::test]
async fn a_muted_device_does_not_auto_resume_media() {
    let (base, state, gw, media_id) = start_media(FakeLlm::new(vec![])).await;
    state.voice.synthesize_wake_acks(false).await;
    shorten_window(&base, 5_000).await;

    send_keyword_classed(&gw, 2, "你好小瑞", false, Some("wake")).await;
    let stop = tokio::time::timeout(Duration::from_secs(5), async {
        gw.until(|f| matches!(f, CoreFrame::Stop { task_id, .. } if task_id == &media_id))
            .await
    })
    .await;
    let CoreFrame::Stop { task_id, .. } = stop.expect("the takeover must stop the media") else {
        unreachable!()
    };
    gw.send(&GatewayFrame::StopReceipt {
        task_id,
        stage: "device_confirmed".into(),
        played_ms: Some(300),
        consumed_ms: None,
        progress_basis: None,
        detail: None,
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        state.music.sessions_json()["dot2-d"]["state"],
        "paused",
        "the wake must hard-pause the media (slice OFF is the default)"
    );
    confirm_next_voice_play_bounded(&gw).await;

    // Mute the way the hardware does it: the device reports its own mute
    // fact (a key press needs no `remote_mute` capability), and the auto-
    // resume must honour it.
    gw.send(&GatewayFrame::MuteState {
        device: "dot2-d".into(),
        ts: hm_core::id::now_ms(),
        seq: 6,
        muted: true,
        source: "button".into(),
        task_id: None,
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mode = mode_via_http(&base).await;
    assert_eq!(mode["devices"][0]["muted"], true, "{mode}");

    // Give the window its full close (5 s window + sweep) and then some: the
    // media must stay paused and no auto-resume may be recorded.
    tokio::time::sleep(Duration::from_millis(9_000)).await;
    assert_eq!(
        state.music.sessions_json()["dot2-d"]["state"],
        "paused",
        "a muted device must not auto-resume its paused media"
    );
    let log = state.voice.recent(100);
    assert!(
        !log.iter()
            .any(|e| e["kind"] == "media_takeover_auto_resumed"),
        "no auto-resume may be recorded for a muted device: {log:?}"
    );
}
