//! `music-svc/v1` PR 2 integration tests:
//! - `/v1/stream/{id}` manual redirects (`<= 3` hops for `301/302/303/307/308`),
//!   non-`2xx` rejection, `/v1/search` `302` rejection, cross-origin auth stripping,
//!   monotonic `Public` SSRF latching, and self-loopback port blocking.
//! - Pre-decoder rejection of `200 OK` non-audio `Content-Type` (`MUSIC_STREAM_INVALID`)
//!   on both `Source::Online` and `Source::Library`, while allowing
//!   `application/octet-stream` and missing `Content-Type`.
//! - Bounded (`<= 8 KiB`) structured non-`2xx` JSON error parsing (envelope + flat
//!   fallback), non-retryable clamp, URL/token/control-char redaction, concise
//!   Chinese TTS via `facts::render_fact`, and `music.search` online error reporting.

mod common;

use axum::extract::{Path as AxPath, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use hm_core::agent::facts::render_fact;
use hm_core::api::AppState;
use hm_core::config::{MusicConfig, MusicConnection};
use hm_core::tool::mocks::MockInject;
use hm_core::tool::music::{Source, Track};
use hm_core::tool::{ToolCtx, ToolStatus};
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const TEST_TOKEN: &str = "pr2-secret-token-7788";

fn tiny_wav() -> Vec<u8> {
    let rate = 24_000u32;
    let samples = 2_400usize;
    let data_len = (samples * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..samples {
        let s =
            ((440.0 * i as f32 * 2.0 * std::f32::consts::PI / rate as f32).sin() * 4000.0) as i16;
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

async fn setup_app_with_device() -> (Arc<AppState>, common::FakeDevice) {
    let store = Arc::new(hm_core::store::Store::open_in_memory().unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::with_overrides(
        store,
        std::path::PathBuf::from("./data-test"),
        MockInject::default(),
        None,
        None,
        None,
        None,
    );
    let gw_probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let gw_addr = gw_probe.local_addr().unwrap();
    drop(gw_probe);
    let hub = state.hub.clone();
    tokio::spawn(async move {
        let _ = hub.listen(gw_addr).await;
    });
    let dev = common::spawn_fake_device(gw_addr.port()).await;
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while state.hub.primary_audio_out().is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fake device registered");
    (state, dev)
}

fn ctx(task: &str) -> ToolCtx {
    ToolCtx::new(task, "C-pr2", Arc::new(AtomicBool::new(false)))
}

fn seed_online_candidate(state: &AppState, task: &str, base: &str, id: &str, title: &str) {
    state.music.remember_candidates(
        task,
        &[Track {
            source: Source::Online,
            id: id.into(),
            title: title.into(),
            artist: "Tester".into(),
            binding: format!("{}|", base.trim_end_matches('/')),
        }],
    );
}

#[tokio::test]
async fn online_stream_follows_bounded_redirects_strips_auth_and_blocks_ssrf() {
    let (state, _dev) = setup_app_with_device().await;
    let fake_core_port: u16 = 18931;
    state.music.set_http_port(fake_core_port);

    // Secondary origin B to verify cross-origin auth stripping & bounce-back.
    let origin_b_seen_auth: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let origin_a_bounce_seen_auth: Arc<Mutex<Vec<Option<String>>>> =
        Arc::new(Mutex::new(Vec::new()));
    let listener_a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_a = listener_a.local_addr().unwrap();
    let listener_b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_b = listener_b.local_addr().unwrap();

    let b_auth = origin_b_seen_auth.clone();
    let b_bounce_auth = origin_b_seen_auth.clone();
    let app_b = axum::Router::new()
        .route(
            "/cdn/audio.wav",
            get(move |headers: HeaderMap| {
                let b_auth = b_auth.clone();
                async move {
                    b_auth.lock().unwrap().push(
                        headers
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned),
                    );
                    (
                        [(axum::http::header::CONTENT_TYPE, "audio/wav")],
                        tiny_wav(),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/bounce-to-a",
            get(move |headers: HeaderMap| {
                let b_auth = b_bounce_auth.clone();
                async move {
                    b_auth.lock().unwrap().push(
                        headers
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned),
                    );
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [("location", format!("http://{addr_a}/bounce-final"))],
                    )
                }
            }),
        )
        .route(
            "/bounce-to-lan",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [("location", "http://192.168.1.50/private.mp3")],
                )
            }),
        );
    tokio::spawn(async move {
        let _ = axum::serve(listener_b, app_b).await;
    });

    let a_bounce_auth = origin_a_bounce_seen_auth.clone();
    let app_a = axum::Router::new()
        .route(
            "/v1/search",
            get(move || async move {
                (
                    StatusCode::FOUND,
                    [("location", format!("http://{addr_b}/cdn/audio.wav"))],
                )
            }),
        )
        .route(
            "/v1/stream/{id}",
            get(
                move |AxPath(id): AxPath<String>, headers: HeaderMap| async move {
                    let auth_ok = headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        == Some(&format!("Bearer {TEST_TOKEN}"));
                    if !auth_ok {
                        return (StatusCode::UNAUTHORIZED, "missing bearer").into_response();
                    }
                    match id.as_str() {
                        // 3 hops using 301 -> 302 -> 307 -> 200 OK on origin B
                        "hops-3" => (
                            StatusCode::MOVED_PERMANENTLY,
                            [("location", format!("http://{addr_a}/step2"))],
                        )
                            .into_response(),
                        // 4 hops (exceeds max_hops = 3)
                        "hops-4" => (
                            StatusCode::FOUND,
                            [("location", format!("http://{addr_a}/step1"))],
                        )
                            .into_response(),
                        // 303 and 308
                        "hop-303" => (
                            StatusCode::SEE_OTHER,
                            [("location", format!("http://{addr_b}/cdn/audio.wav"))],
                        )
                            .into_response(),
                        "hop-308" => (
                            StatusCode::PERMANENT_REDIRECT,
                            [("location", format!("http://{addr_b}/cdn/audio.wav"))],
                        )
                            .into_response(),
                        // Non-followable 3xx statuses: 300, 304, 305
                        "status-300" => (
                            StatusCode::MULTIPLE_CHOICES,
                            [("location", format!("http://{addr_b}/cdn/audio.wav"))],
                        )
                            .into_response(),
                        "status-304" => StatusCode::NOT_MODIFIED.into_response(),
                        "status-305" => (
                            StatusCode::USE_PROXY,
                            [("location", format!("http://{addr_b}/cdn/audio.wav"))],
                        )
                            .into_response(),
                        // A -> B -> A bounce-back
                        "bounce-a-b-a" => (
                            StatusCode::FOUND,
                            [("location", format!("http://{addr_b}/bounce-to-a"))],
                        )
                            .into_response(),
                        // 2-hop bounce to private LAN
                        "bounce-lan" => (
                            StatusCode::FOUND,
                            [("location", format!("http://{addr_b}/bounce-to-lan"))],
                        )
                            .into_response(),
                        // Direct SSRF redirects
                        "ssrf-lan" => (
                            StatusCode::FOUND,
                            [("location", "http://192.168.1.50/secret.mp3")],
                        )
                            .into_response(),
                        "ssrf-cgnat" => (
                            StatusCode::FOUND,
                            [("location", "http://100.64.0.1/tailscale.mp3")],
                        )
                            .into_response(),
                        "ssrf-meta" => (
                            StatusCode::FOUND,
                            [("location", "http://169.254.169.254/latest/meta-data/")],
                        )
                            .into_response(),
                        "ssrf-file" => (StatusCode::FOUND, [("location", "file:///etc/passwd")])
                            .into_response(),
                        "ssrf-self" => (
                            StatusCode::FOUND,
                            [(
                                "location",
                                format!("http://127.0.0.1:{fake_core_port}/api/v0/status"),
                            )],
                        )
                            .into_response(),
                        _ => StatusCode::NOT_FOUND.into_response(),
                    }
                },
            ),
        )
        .route(
            "/step1",
            get(move || async move {
                (
                    StatusCode::FOUND,
                    [("location", format!("http://{addr_a}/step2"))],
                )
            }),
        )
        .route(
            "/step2",
            get(move || async move {
                (
                    StatusCode::FOUND,
                    [("location", format!("http://{addr_a}/step3"))],
                )
            }),
        )
        .route(
            "/step3",
            get(move || async move {
                (
                    StatusCode::TEMPORARY_REDIRECT,
                    [("location", format!("http://{addr_b}/cdn/audio.wav"))],
                )
            }),
        )
        .route(
            "/bounce-final",
            get(move |headers: HeaderMap| {
                let seen = a_bounce_auth.clone();
                async move {
                    seen.lock().unwrap().push(
                        headers
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned),
                    );
                    (
                        [(axum::http::header::CONTENT_TYPE, "audio/wav")],
                        tiny_wav(),
                    )
                        .into_response()
                }
            }),
        );
    tokio::spawn(async move {
        let _ = axum::serve(listener_a, app_a).await;
    });

    let base_a = format!("http://{addr_a}");
    state
        .config
        .save_music(
            MusicConfig {
                enabled: true,
                prefer_local: true,
                library: None,
                online: Some(MusicConnection {
                    endpoint: base_a.clone(),
                    user: String::new(),
                }),
            },
            None,
            Some(TEST_TOKEN),
            "test",
        )
        .unwrap();

    // 1. `/v1/search` returning 302 MUST be rejected (no redirects on search).
    let search = state
        .registry
        .call(
            "music.search",
            json!({ "query": "test", "source": "online" }),
            &ctx("T-search-302"),
        )
        .await;
    assert_eq!(search.status, ToolStatus::Completed);
    let sval = search.result.unwrap();
    assert_eq!(sval["status"], "online_error");
    assert_eq!(sval["online_error"], "MUSIC_HTTP");

    // 2. 1..=3 hops (301/302/303/307/308) succeed and strip auth across origin B.
    for id in ["hops-3", "hop-303", "hop-308"] {
        seed_online_candidate(&state, "T-ok", &base_a, id, id);
        let res = state
            .registry
            .call(
                "music.play",
                json!({ "source": "online", "id": id }),
                &ctx("T-ok"),
            )
            .await;
        assert_eq!(
            res.status,
            ToolStatus::Completed,
            "expected {id} to play: {res:?}"
        );
    }

    // 3. A -> B -> A bounce-back strips Authorization permanently.
    seed_online_candidate(&state, "T-bounce", &base_a, "bounce-a-b-a", "Bounce");
    let res = state
        .registry
        .call(
            "music.play",
            json!({ "source": "online", "id": "bounce-a-b-a" }),
            &ctx("T-bounce"),
        )
        .await;
    assert_eq!(res.status, ToolStatus::Completed, "{res:?}");
    assert_eq!(
        origin_a_bounce_seen_auth.lock().unwrap().as_slice(),
        &[None],
        "bounce-back to origin A must NOT re-attach Authorization"
    );
    {
        let seen_b = origin_b_seen_auth.lock().unwrap();
        assert_eq!(
            seen_b.len(),
            4,
            "origin B must serve 3 audio redirects + 1 bounce hop"
        );
        assert!(
            seen_b.iter().all(Option::is_none),
            "origin B must never receive Authorization: {seen_b:?}"
        );
    }

    // 4. 4th hop, non-followable 300/304/305, and all SSRF/bounce-LAN targets fail cleanly BEFORE Symphonia.
    for id in [
        "hops-4",
        "status-300",
        "status-304",
        "status-305",
        "bounce-lan",
        "ssrf-lan",
        "ssrf-cgnat",
        "ssrf-meta",
        "ssrf-file",
        "ssrf-self",
    ] {
        seed_online_candidate(&state, "T-fail", &base_a, id, id);
        let res = state
            .registry
            .call(
                "music.play",
                json!({ "source": "online", "id": id }),
                &ctx("T-fail"),
            )
            .await;
        assert_eq!(res.status, ToolStatus::Failed, "{id} must fail");
        assert_eq!(
            res.error.as_ref().unwrap().code,
            "MUSIC_HTTP",
            "{id} must fail with MUSIC_HTTP (not MUSIC_DECODE): {res:?}"
        );
    }
}

#[tokio::test]
async fn stream_rejects_200_ok_non_audio_content_types_before_decoder() {
    let (state, _dev) = setup_app_with_device().await;
    let online_stream_requests = Arc::new(AtomicUsize::new(0));
    let online_stream_requests_c = online_stream_requests.clone();

    let app = axum::Router::new()
        .route(
            "/v1/stream/{id}",
            get(move |AxPath(id): AxPath<String>| {
                let reqs = online_stream_requests_c.clone();
                async move {
                    reqs.fetch_add(1, Ordering::SeqCst);
                    match id.as_str() {
                        "ct-html" => (
                            [(axum::http::header::CONTENT_TYPE, "Text/HTML; charset=utf-8")],
                            "<html>vip</html>",
                        )
                            .into_response(),
                        "ct-plain" => (
                            [(axum::http::header::CONTENT_TYPE, "text/plain")],
                            "error text",
                        )
                            .into_response(),
                        "ct-json" => (
                            [(axum::http::header::CONTENT_TYPE, "APPLICATION/JSON")],
                            r#"{"error":"vip"}"#,
                        )
                            .into_response(),
                        "ct-problem" => (
                            [(
                                axum::http::header::CONTENT_TYPE,
                                "application/problem+json; charset=utf-8",
                            )],
                            r#"{"title":"bad"}"#,
                        )
                            .into_response(),
                        "ct-xml" => (
                            [(axum::http::header::CONTENT_TYPE, "application/xml")],
                            "<err/>",
                        )
                            .into_response(),
                        "ct-xhtml" => (
                            [(axum::http::header::CONTENT_TYPE, "application/xhtml+xml")],
                            "<html/>",
                        )
                            .into_response(),
                        "ct-hls1" => (
                            [(
                                axum::http::header::CONTENT_TYPE,
                                "application/vnd.apple.mpegurl",
                            )],
                            "#EXTM3U\n",
                        )
                            .into_response(),
                        "ct-hls2" => (
                            [(axum::http::header::CONTENT_TYPE, "application/x-mpegurl")],
                            "#EXTM3U\n",
                        )
                            .into_response(),
                        "ct-hls3" => (
                            [(axum::http::header::CONTENT_TYPE, "audio/mpegurl")],
                            "#EXTM3U\n",
                        )
                            .into_response(),
                        "ct-hls4" => (
                            [(axum::http::header::CONTENT_TYPE, "audio/x-mpegurl")],
                            "#EXTM3U\n",
                        )
                            .into_response(),
                        "ct-octet" => (
                            [(axum::http::header::CONTENT_TYPE, "application/octet-stream")],
                            tiny_wav(),
                        )
                            .into_response(),
                        "ct-none" => {
                            let mut resp = tiny_wav().into_response();
                            resp.headers_mut().remove(axum::http::header::CONTENT_TYPE);
                            resp
                        }
                        _ => StatusCode::NOT_FOUND.into_response(),
                    }
                }
            }),
        )
        .route(
            "/rest/stream.view",
            get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "application/json; charset=utf-8",
                    )],
                    r#"{"subsonic-response":{"status":"failed"}}"#,
                )
                    .into_response()
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    state
        .config
        .save_music(
            MusicConfig {
                enabled: true,
                prefer_local: true,
                library: Some(MusicConnection {
                    endpoint: base.clone(),
                    user: "demo".into(),
                }),
                online: Some(MusicConnection {
                    endpoint: base.clone(),
                    user: String::new(),
                }),
            },
            Some("lib-secret"),
            Some(TEST_TOKEN),
            "test",
        )
        .unwrap();

    // 1. All 10 forbidden 200 OK Content-Type variants reject with MUSIC_STREAM_INVALID.
    for (id, expected_mime) in [
        ("ct-html", "text/html"),
        ("ct-plain", "text/plain"),
        ("ct-json", "application/json"),
        ("ct-problem", "application/problem+json"),
        ("ct-xml", "application/xml"),
        ("ct-xhtml", "application/xhtml+xml"),
        ("ct-hls1", "application/vnd.apple.mpegurl"),
        ("ct-hls2", "application/x-mpegurl"),
        ("ct-hls3", "audio/mpegurl"),
        ("ct-hls4", "audio/x-mpegurl"),
    ] {
        seed_online_candidate(&state, "T-mime", &base, id, id);
        let res = state
            .registry
            .call(
                "music.play",
                json!({ "source": "online", "id": id }),
                &ctx("T-mime"),
            )
            .await;
        assert_eq!(res.status, ToolStatus::Failed, "{id} must fail");
        let err = res.error.as_ref().unwrap();
        assert_eq!(err.code, "MUSIC_STREAM_INVALID", "{id}: {res:?}");
        assert!(!err.retryable);
        assert!(err.detail.contains(expected_mime), "{id}: {}", err.detail);
        assert!(!err.detail.contains(TEST_TOKEN));
        let fact = res.fact.as_ref().unwrap();
        let spoken = render_fact(&res, fact);
        assert_eq!(
            spoken,
            format!("没有完成《{id}》的播放：音频流格式异常，无法播放。")
        );
    }

    // Also applies consistently on `Source::Library` (e.g. Subsonic 200 OK JSON error).
    state.music.remember_candidates(
        "T-lib-mime",
        &[Track {
            source: Source::Library,
            id: "lib-json".into(),
            title: "SubsonicErr".into(),
            artist: "A".into(),
            binding: format!("{base}|demo"),
        }],
    );
    let lib_res = state
        .registry
        .call(
            "music.play",
            json!({ "source": "library", "id": "lib-json" }),
            &ctx("T-lib-mime"),
        )
        .await;
    assert_eq!(lib_res.status, ToolStatus::Failed);
    assert_eq!(lib_res.error.unwrap().code, "MUSIC_STREAM_INVALID");

    // Verify no `music_stream_open` (Symphonia spawn) or `music_play_start` occurred for any rejected stream.
    let events = state.voice.recent(200);
    assert!(
        !events
            .iter()
            .any(|e| e["kind"] == "music_stream_open" || e["kind"] == "music_play_start"),
        "forbidden 200 OK MIME must never spawn Symphonia or start play: {events:?}"
    );
    assert_eq!(
        online_stream_requests.load(Ordering::SeqCst),
        10,
        "expected exactly 10 online MIME-rejection requests before playable streams"
    );
    let rejected_count = events
        .iter()
        .filter(|e| e["kind"] == "music_stream_rejected" && e["code"] == "MUSIC_STREAM_INVALID")
        .count();
    assert_eq!(
        rejected_count, 11,
        "expected 10 online + 1 library music_stream_rejected events"
    );

    // 2. `application/octet-stream` and absent `Content-Type` still play cleanly!
    for id in ["ct-octet", "ct-none"] {
        seed_online_candidate(&state, "T-ok-mime", &base, id, id);
        let res = state
            .registry
            .call(
                "music.play",
                json!({ "source": "online", "id": id }),
                &ctx("T-ok-mime"),
            )
            .await;
        assert_eq!(
            res.status,
            ToolStatus::Completed,
            "{id} should play: {res:?}"
        );
    }
    assert_eq!(online_stream_requests.load(Ordering::SeqCst), 12);
}

#[tokio::test]
async fn online_structured_non_2xx_errors_map_codes_tts_and_search_errors() {
    let (state, _dev) = setup_app_with_device().await;

    let app = axum::Router::new()
        .route(
            "/v1/search",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                match q.get("q").map(String::as_str).unwrap_or("") {
                    "unauth" => (
                        StatusCode::UNAUTHORIZED,
                        axum::Json(json!({
                            "error": {
                                "code": "UNAUTHORIZED",
                                "message": "Invalid Bearer token-abc at https://internal.lan/auth",
                                "retryable": true
                            }
                        })),
                    )
                        .into_response(),
                    "ratelimit" => (
                        StatusCode::TOO_MANY_REQUESTS,
                        axum::Json(json!({
                            "code": "RATE_LIMITED",
                            "message": "quota exceeded",
                            "retryable": true
                        })),
                    )
                        .into_response(),
                    "upstream" => (
                        StatusCode::BAD_GATEWAY,
                        axum::Json(json!({
                            "error": {
                                "code": "UPSTREAM_ERROR",
                                "message": "upstream timeout"
                            }
                        })),
                    )
                        .into_response(),
                    _ => axum::Json(json!({ "results": [] })).into_response(),
                }
            }),
        )
        .route(
            "/v1/stream/{id}",
            get(|AxPath(id): AxPath<String>| async move {
                match id.as_str() {
                    // Nested envelope with conflicting `retryable: true` -> MUST clamp to false!
                    "err-vip" => (
                        StatusCode::FORBIDDEN,
                        [(axum::http::header::CONTENT_TYPE, "application/problem+json")],
                        json!({
                            "error": {
                                "code": "VIP_REQUIRED",
                                "message": format!("VIP needed at https://secret.cdn.invalid/x?token=xyz Bearer leak123 {TEST_TOKEN}\r\n\x07"),
                                "retryable": true
                            }
                        })
                        .to_string(),
                    )
                        .into_response(),
                    // Flat fallback
                    "err-geo" => (
                        StatusCode::FORBIDDEN,
                        axum::Json(json!({
                            "code": "GEO_BLOCKED",
                            "message": "not available in region",
                            "retryable": true
                        })),
                    )
                        .into_response(),
                    "err-notfound" => (
                        StatusCode::NOT_FOUND,
                        axum::Json(json!({
                            "error": { "code": "NOT_FOUND", "message": "gone", "retryable": true }
                        })),
                    )
                        .into_response(),
                    "err-rate" => (
                        StatusCode::TOO_MANY_REQUESTS,
                        axum::Json(json!({
                            "error": { "code": "RATE_LIMITED", "message": "slow down", "retryable": true }
                        })),
                    )
                        .into_response(),
                    "err-fmt" => (
                        StatusCode::UNSUPPORTED_MEDIA_TYPE,
                        axum::Json(json!({
                            "code": "UNSUPPORTED_FORMAT",
                            "message": "opus only",
                            "retryable": true
                        })),
                    )
                        .into_response(),
                    "err-unauth" => (
                        StatusCode::UNAUTHORIZED,
                        axum::Json(json!({
                            "error": { "code": "UNAUTHORIZED", "message": "bad token", "retryable": true }
                        })),
                    )
                        .into_response(),
                    "err-upstream" => (
                        StatusCode::BAD_GATEWAY,
                        axum::Json(json!({
                            "code": "UPSTREAM_ERROR",
                            "message": "bad gateway"
                        })),
                    )
                        .into_response(),
                    // Fallback cases: oversized (> 8 KiB), non-JSON, empty, unknown code
                    "err-oversized" => {
                        let huge = format!(
                            r#"{{"error":{{"code":"VIP_REQUIRED","message":"{}"}}}}"#,
                            "A".repeat(10 * 1024)
                        );
                        (
                            StatusCode::FORBIDDEN,
                            [(axum::http::header::CONTENT_TYPE, "application/json")],
                            huge,
                        )
                            .into_response()
                    }
                    "err-plain" => (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        [(axum::http::header::CONTENT_TYPE, "text/plain")],
                        r#"{"code":"VIP_REQUIRED"}"#,
                    )
                        .into_response(),
                    "err-empty" => (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        [(axum::http::header::CONTENT_TYPE, "application/json")],
                        "",
                    )
                        .into_response(),
                    "err-unknown" => (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({ "error": { "code": "SOMETHING_NEW", "message": "x" } })),
                    )
                        .into_response(),
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    state
        .config
        .save_music(
            MusicConfig {
                enabled: true,
                prefer_local: true,
                library: None,
                online: Some(MusicConnection {
                    endpoint: base.clone(),
                    user: String::new(),
                }),
            },
            None,
            Some(TEST_TOKEN),
            "test",
        )
        .unwrap();

    // 1. All 7 canonical codes: mapped code, retryable clamp, and concise Chinese TTS via render_fact.
    for (id, expected_code, expected_retryable, expected_tts) in [
        (
            "err-vip",
            "MUSIC_VIP_REQUIRED",
            false,
            "这首歌需要会员才能播放",
        ),
        (
            "err-geo",
            "MUSIC_GEO_BLOCKED",
            false,
            "这首歌在当前地区无法播放",
        ),
        (
            "err-notfound",
            "MUSIC_NOT_FOUND",
            false,
            "在线服务里没有找到这首歌",
        ),
        (
            "err-rate",
            "MUSIC_RATE_LIMITED",
            true,
            "在线音乐请求太频繁，稍后再试",
        ),
        (
            "err-fmt",
            "MUSIC_UNSUPPORTED_FORMAT",
            false,
            "这首歌的音频格式暂不支持",
        ),
        (
            "err-unauth",
            "MUSIC_UNAUTHORIZED",
            false,
            "在线音乐鉴权失败，请检查令牌",
        ),
        (
            "err-upstream",
            "MUSIC_UPSTREAM_ERROR",
            true,
            "在线音乐上游暂时异常，稍后再试",
        ),
    ] {
        seed_online_candidate(&state, "T-err", &base, id, "晴天");
        let res = state
            .registry
            .call(
                "music.play",
                json!({ "source": "online", "id": id }),
                &ctx("T-err"),
            )
            .await;
        assert_eq!(res.status, ToolStatus::Failed, "{id}");
        let err = res.error.as_ref().unwrap();
        assert_eq!(err.code, expected_code, "{id}: {res:?}");
        assert_eq!(
            err.retryable, expected_retryable,
            "{id}: retryable mismatch"
        );
        let fact = res.fact.as_ref().unwrap();
        let spoken = render_fact(&res, fact);
        assert_eq!(spoken, format!("没有完成《晴天》的播放：{expected_tts}。"));
        assert!(!spoken.contains("VIP needed") && !spoken.contains("http"));
    }

    // Verify redaction and control-char stripping in ring event for `err-vip`.
    let recent_events = state.voice.recent(100);
    let vip_event = recent_events
        .iter()
        .find(|e| e["kind"] == "music_stream_rejected" && e["code"] == "MUSIC_VIP_REQUIRED")
        .expect("missing music_stream_rejected event for MUSIC_VIP_REQUIRED");
    let vip_cause = vip_event["cause"]
        .as_str()
        .expect("vip event must carry string cause");
    assert!(
        !vip_cause.chars().any(char::is_control),
        "control chars must be stripped from ring event cause: {vip_cause:?}"
    );
    let events_json = serde_json::to_string(&recent_events).unwrap();
    assert!(!events_json.contains("secret.cdn.invalid"));
    assert!(!events_json.contains("leak123"));
    assert!(!events_json.contains(TEST_TOKEN));
    assert!(!events_json.contains("\\u0007"));
    assert!(!events_json.contains("\\r"));
    assert!(!events_json.contains("\\n"));

    // 2. Oversized (> 8 KiB), non-JSON, empty, and unknown code fall back cleanly to MUSIC_HTTP.
    for id in ["err-oversized", "err-plain", "err-empty", "err-unknown"] {
        seed_online_candidate(&state, "T-fb", &base, id, "晴天");
        let res = state
            .registry
            .call(
                "music.play",
                json!({ "source": "online", "id": id }),
                &ctx("T-fb"),
            )
            .await;
        assert_eq!(res.status, ToolStatus::Failed);
        assert_eq!(
            res.error.unwrap().code,
            "MUSIC_HTTP",
            "{id} must fallback to MUSIC_HTTP"
        );
    }

    // 3. `music.search` distinguishes online errors instead of saying "没找到这首歌…".
    for (q, expected_code, expected_answer) in [
        (
            "unauth",
            "MUSIC_UNAUTHORIZED",
            "在线音乐鉴权失败，请检查令牌。",
        ),
        (
            "ratelimit",
            "MUSIC_RATE_LIMITED",
            "在线音乐请求太频繁，稍后再试。",
        ),
        (
            "upstream",
            "MUSIC_UPSTREAM_ERROR",
            "在线音乐上游暂时异常，稍后再试。",
        ),
    ] {
        let res = state
            .registry
            .call(
                "music.search",
                json!({ "query": q, "source": "online" }),
                &ctx("T-search-err"),
            )
            .await;
        assert_eq!(res.status, ToolStatus::Completed);
        let val = res.result.unwrap();
        assert_eq!(val["status"], "online_error");
        assert_eq!(val["online_error"], expected_code);
        assert_eq!(val["rendered_answer"], expected_answer);
    }
}

#[tokio::test]
async fn story_and_radio_streams_reject_3xx_before_decoder() {
    let (state, _dev) = setup_app_with_device().await;
    let app = axum::Router::new()
        .route(
            "/v1/search",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                match q.get("q").map(String::as_str).unwrap_or("") {
                    "童话" => axum::Json(json!({
                        "query": "童话",
                        "results": [{ "id": "cat:302:1", "kind": "album", "title": "童话" }]
                    }))
                    .into_response(),
                    _ => axum::Json(json!({
                        "query": "news",
                        "results": [{ "id": "stn-302", "title": "测试电台", "artist": "radio" }]
                    }))
                    .into_response(),
                }
            }),
        )
        .route(
            "/v1/album/cat:302",
            get(|| async {
                axum::Json(json!({
                    "id": "cat:302",
                    "episodes": [{ "id": "cat:302:1", "title": "第一集" }]
                }))
            }),
        )
        .route(
            "/v1/stations",
            get(|| async {
                axum::Json(json!({
                    "stations": [{ "id": "stn-302", "title": "测试电台" }]
                }))
            }),
        )
        .route(
            "/v1/stream/{id}",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [("location", "http://127.0.0.1:1/never-follow.mp3")],
                    "redirect body must not enter Symphonia",
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    state
        .config
        .save_personal_endpoint(
            hm_core::config::STORY_KEY,
            hm_core::config::STORY_TOKEN_SECRET,
            hm_core::config::PersonalEndpointConfig {
                enabled: true,
                url: base.clone(),
                ..Default::default()
            },
            None,
            "test",
        )
        .unwrap();
    state
        .config
        .save_personal_endpoint(
            hm_core::config::RADIO_KEY,
            hm_core::config::RADIO_TOKEN_SECRET,
            hm_core::config::PersonalEndpointConfig {
                enabled: true,
                url: base.clone(),
                ..Default::default()
            },
            None,
            "test",
        )
        .unwrap();

    let story_res = state
        .registry
        .call(
            "story.play",
            json!({ "query": "童话" }),
            &ctx("T-story-302"),
        )
        .await;
    assert_eq!(story_res.status, ToolStatus::Failed, "{story_res:?}");
    let story_err = story_res.error.as_ref().unwrap();
    assert_eq!(story_err.code, "STORY_STREAM_ERROR");
    assert!(
        story_err.detail.contains("302"),
        "story 302 must fail on HTTP status before decoder: {}",
        story_err.detail
    );

    let radio_res = state
        .registry
        .call(
            "radio.play",
            json!({ "query": "news" }),
            &ctx("T-radio-302"),
        )
        .await;
    assert_eq!(radio_res.status, ToolStatus::Failed, "{radio_res:?}");
    let radio_err = radio_res.error.as_ref().unwrap();
    assert_eq!(radio_err.code, "RADIO_STREAM_ERROR");
    assert!(
        radio_err.detail.contains("302"),
        "radio 302 must fail on HTTP status before decoder: {}",
        radio_err.detail
    );

    let events = state.voice.recent(100);
    assert!(
        !events
            .iter()
            .any(|e| e["kind"] == "music_stream_open" || e["kind"] == "music_play_start"),
        "302 on story/radio must never spawn Symphonia: {events:?}"
    );
}

#[tokio::test]
async fn music_probe_health_search_stream_formats_and_concurrency() {
    use common::{FakeHealthMode, FakeOnlineStreamMode};
    use std::time::{Duration, Instant};

    let (state, _dev) = setup_app_with_device().await;
    let fake = common::spawn_fake_music().await;
    common::configure_music(&state.store, &fake, false, true, true, true);

    // 1. `/health` 200 (`status: "ok"`) passes without hitting `/v1/health`.
    let p = state.music.probe().await;
    assert_eq!(p["ok"], true, "{p}");
    assert_eq!(p["online"]["health_path"], "/health");
    assert_eq!(p["online"]["stream_probe"]["status"], "ok");
    assert_eq!(p["online"]["stream_probe"]["http_status"], 206);
    assert_eq!(p["online"]["stream_probe"]["sniff"], "wav");
    assert_eq!(p["online"]["stream_probe"]["bytes_read"], 4096);
    assert_eq!(fake.count("health"), 1);
    assert_eq!(fake.count("v1_health"), 0);
    assert!(!fake.saw_legacy_internal_token.load(Ordering::SeqCst));

    // 2. Legacy `{"ok": true}` on `/health` passes without hitting `/v1/health`.
    fake.clear();
    *fake.health_mode.lock().unwrap() = FakeHealthMode::LegacyOkBool;
    let p = state.music.probe().await;
    assert_eq!(p["ok"], true, "{p}");
    assert_eq!(p["online"]["health_path"], "/health");
    assert_eq!(fake.count("v1_health"), 0);

    // 3. `/health` 404 falls back to `/v1/health` and records `health_path`.
    fake.clear();
    *fake.health_mode.lock().unwrap() = FakeHealthMode::FallbackV1Health;
    let p = state.music.probe().await;
    assert_eq!(p["ok"], true, "{p}");
    assert_eq!(p["online"]["health_path"], "/v1/health");
    assert_eq!(fake.count("health"), 1);
    assert_eq!(fake.count("v1_health"), 1);

    // 4. `/health` 401, 403, 500, 302, and >8 KiB 200 OK fail fast WITHOUT calling `/v1/health`.
    for (mode, expected_hint) in [
        (FakeHealthMode::Health401Structured, "鉴权"),
        (FakeHealthMode::Health403Structured, "地区"),
        (FakeHealthMode::Health500Structured, "上游"),
        (FakeHealthMode::Health302Redirect, "状态"),
        (FakeHealthMode::HealthOversized200, "解析"),
    ] {
        fake.clear();
        *fake.health_mode.lock().unwrap() = mode;
        let p = state.music.probe().await;
        assert_eq!(p["ok"], false, "{p}");
        assert_eq!(p["online"]["ok"], false);
        assert_eq!(fake.count("v1_health"), 0, "must not fallback on non-404");
        assert!(
            p["online"]["detail"]
                .as_str()
                .unwrap_or("")
                .contains(expected_hint),
            "unexpected detail: {p}"
        );
        let serialized = serde_json::to_string(&p).unwrap();
        assert!(!serialized.contains(common::ONLINE_TOKEN));
        assert!(!serialized.contains(&fake.base));
    }

    // 5. Keyless LAN `/health` + `/v1/search` + `/v1/stream` sends zero auth headers.
    *fake.health_mode.lock().unwrap() = FakeHealthMode::OkStatus;
    fake.allow_keyless_online.store(true, Ordering::SeqCst);
    state
        .config
        .save_music(
            MusicConfig {
                enabled: true,
                prefer_local: true,
                library: None,
                online: Some(MusicConnection {
                    endpoint: fake.base.clone(),
                    user: String::new(),
                }),
            },
            None,
            Some(""),
            "test",
        )
        .unwrap();
    fake.clear();
    let p = state.music.probe().await;
    assert_eq!(p["ok"], true, "keyless 3-step probe must pass: {p}");
    assert_eq!(fake.count("health"), 1);
    assert_eq!(fake.count("online_search:"), 1);
    assert_eq!(fake.count("online_stream:"), 1);
    assert!(!fake.saw_legacy_internal_token.load(Ordering::SeqCst));

    // Restore Bearer mode for remaining cases.
    fake.allow_keyless_online.store(false, Ordering::SeqCst);
    common::configure_music(&state.store, &fake, false, true, true, true);

    // 6. Zero search hits -> ok: true, stream probe skipped.
    fake.clear();
    fake.online_search_empty.store(true, Ordering::SeqCst);
    let p = state.music.probe().await;
    assert_eq!(p["ok"], true, "{p}");
    assert_eq!(p["online"]["count"], 0);
    assert_eq!(p["online"]["stream_probe"]["status"], "skipped");
    assert_eq!(fake.count("online_stream:"), 0);
    fake.online_search_empty.store(false, Ordering::SeqCst);

    // 7. 206 Partial Content valid MP3/FLAC/M4A/WAV containers pass cleanly.
    for (ct, payload, expected_sniff) in [
        (
            "audio/mpeg",
            b"ID3\x03\x00\x00\x00\x00\x00\x00\x00\x00".to_vec(),
            "mp3",
        ),
        (
            "audio/flac",
            b"fLaC\x00\x00\x00\x22\x10\x00\x10\x00".to_vec(),
            "flac",
        ),
        (
            "audio/mp4",
            b"\x00\x00\x00\x20ftypM4A \x00\x00\x00\x00".to_vec(),
            "m4a",
        ),
        ("audio/wav", tiny_wav(), "wav"),
    ] {
        *fake.online_stream_mode.lock().unwrap() = FakeOnlineStreamMode::PartialBytes {
            content_type: ct,
            body: payload,
        };
        let p = state.music.probe().await;
        assert_eq!(p["ok"], true, "{expected_sniff}: {p}");
        assert_eq!(p["online"]["stream_probe"]["status"], "ok");
        assert_eq!(p["online"]["stream_probe"]["http_status"], 206);
        assert_eq!(p["online"]["stream_probe"]["sniff"], expected_sniff);
        assert!(p["online"]["warning"].is_null());
    }

    // 8. Large (> 1 MiB) 200 OK ignoring Range reads <= 4096 B and succeeds cleanly.
    *fake.online_stream_mode.lock().unwrap() = FakeOnlineStreamMode::Large200IgnoreRange {
        total_bytes: 2 * 1024 * 1024,
    };
    let p = state.music.probe().await;
    assert_eq!(p["ok"], true, "large 200 OK stream probe must succeed: {p}");
    assert_eq!(p["online"]["stream_probe"]["status"], "ok");
    assert_eq!(p["online"]["stream_probe"]["http_status"], 200);
    assert_eq!(p["online"]["stream_probe"]["bytes_read"], 4096);
    assert_eq!(p["online"]["stream_probe"]["sniff"], "mp3");

    // 9. 200 OK empty / HTML / JSON / *+json / HLS / octet-stream-disguised text rejected.
    for (ct, body) in [
        (Some("audio/mpeg"), Vec::new()),
        (
            Some("text/html; charset=utf-8"),
            b"<html>vip</html>".to_vec(),
        ),
        (Some("application/json"), br#"{"error":"vip"}"#.to_vec()),
        (
            Some("application/problem+json"),
            br#"{"title":"denied"}"#.to_vec(),
        ),
        (
            Some("application/vnd.apple.mpegurl"),
            b"#EXTM3U\n#EXTINF:10,\nseg.ts\n".to_vec(),
        ),
        (
            Some("application/octet-stream"),
            b"<!DOCTYPE html><html>paywall</html>".to_vec(),
        ),
        (None, br#"{"error":{"code":"VIP_REQUIRED"}}"#.to_vec()),
    ] {
        *fake.online_stream_mode.lock().unwrap() = FakeOnlineStreamMode::Raw200 {
            content_type: ct,
            body,
        };
        let p = state.music.probe().await;
        assert_eq!(p["ok"], false, "ct={ct:?} must fail: {p}");
        assert_eq!(p["online"]["stream_probe"]["status"], "failed");
        assert_eq!(p["online"]["stream_probe"]["code"], "MUSIC_STREAM_INVALID");
    }

    // 10. OggS prefix flags clear unsupported-format warning.
    *fake.online_stream_mode.lock().unwrap() = FakeOnlineStreamMode::PartialBytes {
        content_type: "audio/ogg",
        body: b"OggS\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00".to_vec(),
    };
    let p = state.music.probe().await;
    assert_eq!(p["ok"], true, "OggS surfaces warning: {p}");
    assert_eq!(p["online"]["stream_probe"]["status"], "warn");
    assert_eq!(p["online"]["stream_probe"]["sniff"], "ogg");
    let warn = p["online"]["warning"].as_str().unwrap_or("");
    assert!(warn.contains("Ogg"), "missing Ogg warning: {p}");

    // 11. Structured 4xx/5xx error on /v1/stream/{id} maps canonical code cleanly.
    *fake.online_stream_mode.lock().unwrap() = FakeOnlineStreamMode::StructuredError {
        status: 403,
        content_type: "application/json",
        body: json!({
            "error": {
                "code": "VIP_REQUIRED",
                "message": format!("VIP required at https://leak.invalid {}", common::ONLINE_TOKEN),
                "retryable": true
            }
        })
        .to_string(),
    };
    let p = state.music.probe().await;
    assert_eq!(p["ok"], false, "{p}");
    assert_eq!(p["online"]["stream_probe"]["status"], "failed");
    assert_eq!(p["online"]["stream_probe"]["code"], "MUSIC_VIP_REQUIRED");
    let serialized = serde_json::to_string(&p).unwrap();
    assert!(!serialized.contains("leak.invalid"));
    assert!(!serialized.contains(common::ONLINE_TOKEN));

    // 12. Library and online probes execute concurrently (`tokio::join!`).
    *fake.online_stream_mode.lock().unwrap() = FakeOnlineStreamMode::NormalWav;
    common::configure_music(&state.store, &fake, true, true, true, true);
    *fake.library_delay.lock().unwrap() = Some(Duration::from_millis(350));
    *fake.online_delay.lock().unwrap() = Some(Duration::from_millis(350));
    let started = Instant::now();
    let p = state.music.probe().await;
    let elapsed = started.elapsed();
    assert_eq!(p["ok"], true, "{p}");
    assert!(
        elapsed < Duration::from_millis(650),
        "library + online probes should run concurrently (elapsed={elapsed:?})"
    );
}

#[tokio::test]
async fn music_probe_enforces_redirects_ssrf_and_auth_stripping() {
    use common::FakeOnlineStreamMode;

    let (state, _dev) = setup_app_with_device().await;
    let fake_core_port = 18932u16;
    state.music.set_http_port(fake_core_port);
    let fake = common::spawn_fake_music().await;
    common::configure_music(&state.store, &fake, false, true, true, true);

    // Cross-origin CDN server B: verifies Authorization is stripped and supports hop chains.
    let cdn_seen_auth: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let cdn_seen_c = cdn_seen_auth.clone();
    let listener_b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_b = listener_b.local_addr().unwrap();
    let app_b = axum::Router::new()
        .route(
            "/hop1",
            get(move || async move {
                (
                    StatusCode::FOUND,
                    [("location", format!("http://{addr_b}/hop2"))],
                )
            }),
        )
        .route(
            "/hop2",
            get(move || async move {
                (
                    StatusCode::TEMPORARY_REDIRECT,
                    [("location", format!("http://{addr_b}/audio.mp3"))],
                )
            }),
        )
        .route(
            "/hop-too-many",
            get(move || async move {
                (
                    StatusCode::FOUND,
                    [("location", format!("http://{addr_b}/hop1"))],
                )
            }),
        )
        .route(
            "/audio.mp3",
            get(move |headers: HeaderMap| {
                let seen = cdn_seen_c.clone();
                async move {
                    seen.lock().unwrap().push(
                        headers
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned),
                    );
                    (
                        StatusCode::PARTIAL_CONTENT,
                        [(axum::http::header::CONTENT_TYPE, "audio/mpeg")],
                        b"ID3\x03\x00\x00\x00\x00\x00\x00\x00\x00".to_vec(),
                    )
                }
            }),
        );
    tokio::spawn(async move {
        let _ = axum::serve(listener_b, app_b).await;
    });

    // 1. 3-hop cross-origin redirect succeeds and strips Authorization.
    *fake.online_stream_mode.lock().unwrap() = FakeOnlineStreamMode::Redirect {
        status: 302,
        location: format!("http://{addr_b}/hop1"),
    };
    let p = state.music.probe().await;
    assert_eq!(p["ok"], true, "3-hop probe redirect must succeed: {p}");
    assert_eq!(p["online"]["stream_probe"]["status"], "ok");
    assert_eq!(p["online"]["stream_probe"]["sniff"], "mp3");
    assert_eq!(cdn_seen_auth.lock().unwrap().as_slice(), &[None]);

    // 2. 4-hop redirect and SSRF targets (private LAN, CGNAT, metadata, self-loopback) fail.
    for location in [
        format!("http://{addr_b}/hop-too-many"),
        "http://192.168.1.50/private.mp3".into(),
        "http://100.64.0.1/tailscale.mp3".into(),
        "http://169.254.169.254/latest/meta-data/".into(),
        format!("http://127.0.0.1:{fake_core_port}/api/v0/status"),
    ] {
        *fake.online_stream_mode.lock().unwrap() = FakeOnlineStreamMode::Redirect {
            status: 302,
            location: location.clone(),
        };
        let p = state.music.probe().await;
        assert_eq!(p["ok"], false, "redirect to {location} must fail: {p}");
        assert_eq!(p["online"]["stream_probe"]["status"], "failed");
    }
}

#[tokio::test]
async fn music_probe_enforces_six_second_stream_timeout() {
    use common::FakeOnlineStreamMode;
    use std::time::{Duration, Instant};

    let (state, _dev) = setup_app_with_device().await;
    let fake = common::spawn_fake_music().await;
    common::configure_music(&state.store, &fake, false, true, true, true);
    *fake.online_stream_mode.lock().unwrap() =
        FakeOnlineStreamMode::SlowDelay(Duration::from_secs(9));

    let started = Instant::now();
    let p = state.music.probe().await;
    let elapsed = started.elapsed();
    assert_eq!(p["ok"], false, "slow stream probe must time out: {p}");
    assert_eq!(p["online"]["stream_probe"]["status"], "failed");
    assert!(
        elapsed >= Duration::from_secs(5) && elapsed < Duration::from_secs(8),
        "stream probe timeout should enforce ~6s ceiling (elapsed={elapsed:?})"
    );
}
