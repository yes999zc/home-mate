//! Phase 4 Screen-Cast (`DisplayImage` / `DismissImage`) integration tests.
//!
//! Verifies over real TCP HTTP + real TCP Northbound v2 listeners:
//! 1. Serde wire format for `CoreFrame::DisplayImage` and `CoreFrame::DismissImage`.
//! 2. Multi-entity concurrent routing isolation across `esp32-desk`, `esp32-cube`,
//!    and `dot2-plain`: `POST` / `DELETE` deliver exclusively to the addressed
//!    `display_image`-capable device with zero cross-talk to sibling devices and
//!    zero frames ever sent to `dot2-plain`.
//! 3. Capability & existence gates: incapable `dot2-plain` gets `409 Conflict`
//!    on both `POST` and `DELETE`; unknown devices get `404 Not Found`.
//! 4. Strict zero-dependency image validation:
//!    - Valid PNG (`<= 480x320`, `<= 512 KiB`) via JSON base64 and raw `image/png`.
//!    - Valid Baseline JPEG (`SOF0`) via JSON base64 and raw `image/jpeg`.
//!    - Progressive JPEG (`SOF2`) rejected with 400.
//!    - Oversized/zero dimensions (`481x320`, `480x321`, `0x10`) rejected with 400.
//!    - Out-of-range `duration_ms` (`< 500`, `> 60000`) rejected with 400.
//!    - Undersized payload (`< 24 B`) rejected with 400.
//!    - Oversized decoded image (`> 512 KiB`) rejected with 413.
//!    - Oversized HTTP body (`> 768 KiB`) rejected with 413 by route-level `DefaultBodyLimit`.
//!    - Format spoofing (`format: "png"` with JPEG bytes) rejected with 400.
//!    - Malformed JPEG with stuffed `0xFF 0x00` before SOS rejected with 400.
//! 5. Bearer auth enforcement on `POST` and `DELETE /api/v0/devices/{id}/display-image`,
//!    including rejection (`401 Unauthorized`) for unauthenticated private-LAN peers
//!    even when `lan_gateway_exempt = true` (route allowlist + loopback isolation).

use axum::extract::ConnectInfo;
use base64::Engine;
use hm_core::api::{router, AppState};
use hm_core::gateway::{CoreFrame, GatewayFrame, HelloDevice};
use hm_core::store::Store;
use hm_core::tool::mocks::MockInject;
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

fn make_png(width: u32, height: u32, extra_bytes: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(33 + extra_bytes);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(b"IHDR");
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&[8, 2, 0, 0, 0]);
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.resize(out.len() + extra_bytes, 0x42);
    out
}

fn make_jpeg(sof_marker: u8, width: u16, height: u16, extra_bytes: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + extra_bytes);
    out.extend_from_slice(&[0xFF, 0xD8]);
    out.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x0A, b'J', b'F', b'I', b'F', 0, 1, 1, 0]);
    out.extend_from_slice(&[0xFF, sof_marker, 0x00, 0x0B, 8]);
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&[1, 1, 0x11, 0]);
    out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 1, 1, 0, 0, 63, 0]);
    out.resize(out.len() + extra_bytes, 0x55);
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

async fn connect_fake_gateway(
    addr: SocketAddr,
    device_id: &str,
    model: &str,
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
        gateway: "home-mate-gateway-esp32".into(),
        gateway_version: "0.1.0".into(),
        devices: vec![HelloDevice {
            stable_id: device_id.into(),
            model: model.into(),
            firmware: Some("0.1.0".into()),
            capabilities: caps.into_iter().map(String::from).collect(),
            audio_profile: "esp32s3-box-24k".into(),
            wifi_ssid: None,
            default_kws_threshold: None,
            default_kws_score: None,
        }],
        aec_tail_ms: Some(120),
        profile_version: None,
        auth_token: None,
    };
    let mut line = serde_json::to_string(&hello).unwrap();
    line.push('\n');
    wr.write_all(line.as_bytes()).await.unwrap();

    let mut buf = String::new();
    let mut got_ack = false;
    for _ in 0..4 {
        buf.clear();
        let n = tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert!(n > 0);
        if let Ok(CoreFrame::HelloAck { .. }) = serde_json::from_str::<CoreFrame>(buf.trim()) {
            got_ack = true;
            break;
        }
    }
    assert!(got_ack, "expected HelloAck for {device_id}");
    (reader, wr)
}

async fn read_until_frame<F>(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    mut pred: F,
) -> CoreFrame
where
    F: FnMut(&CoreFrame) -> bool,
{
    let mut buf = String::new();
    for _ in 0..16 {
        buf.clear();
        let n = tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut buf))
            .await
            .expect("timed out waiting for CoreFrame")
            .unwrap();
        assert!(n > 0, "socket closed before expected CoreFrame");
        let frame: CoreFrame = serde_json::from_str(buf.trim()).unwrap();
        if pred(&frame) {
            return frame;
        }
    }
    panic!("did not receive matching CoreFrame");
}

/// Drain any non-display-image frames (e.g. `TimeSet`, `ModeSet`, `AssistantState`)
/// for a short window and assert that zero `DisplayImage` or `DismissImage` frames
/// arrived on this gateway socket.
async fn assert_no_display_image_frames(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    device_label: &str,
) {
    let mut buf = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(120);
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            return;
        }
        buf.clear();
        match tokio::time::timeout(rem, reader.read_line(&mut buf)).await {
            Ok(Ok(0)) => panic!("{device_label} socket closed unexpectedly"),
            Ok(Ok(_)) => {
                let frame: CoreFrame = serde_json::from_str(buf.trim()).unwrap();
                assert!(
                    !matches!(
                        frame,
                        CoreFrame::DisplayImage { .. } | CoreFrame::DismissImage { .. }
                    ),
                    "unexpected display-image cross-talk on {device_label}: {frame:?}"
                );
            }
            Ok(Err(e)) => panic!("read error on {device_label}: {e}"),
            Err(_) => return,
        }
    }
}

#[tokio::test]
async fn display_image_wire_contract_validation_and_multi_device_isolation() {
    let tmp = std::env::temp_dir().join(format!(
        "hm-core-test-display-image-{}",
        hm_core::id::now_ms()
    ));
    let store = Arc::new(Store::open_in_memory().unwrap());
    let state = AppState::new(store, tmp.clone(), MockInject::default(), None);
    let token = state.auth.provision("owner").unwrap();

    let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let app = router(state.clone());
    let http_handle = tokio::spawn(async move {
        axum::serve(http_listener, app).await.unwrap();
    });

    let gw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_addr = gw_listener.local_addr().unwrap();
    drop(gw_listener);
    let gw_handle = state.start_gateway_listener(gw_addr);
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Connect two concurrent display_image-capable ESP32 devices AND an incapable Dot2.
    let (mut desk_rd, _desk_wr) = connect_fake_gateway(
        gw_addr,
        "esp32-desk",
        "chd-esp32s3-box-lcd35",
        vec![
            "audio_in",
            "audio_out",
            "play_stream",
            "remote_mute",
            "display_image",
        ],
    )
    .await;
    let (mut cube_rd, _cube_wr) = connect_fake_gateway(
        gw_addr,
        "esp32-cube",
        "xingzhi-cube-1.54tft",
        vec![
            "audio_in",
            "audio_out",
            "play_stream",
            "remote_mute",
            "display_image",
        ],
    )
    .await;
    let (mut dot_rd, _dot_wr) = connect_fake_gateway(
        gw_addr,
        "dot2-plain",
        "dot2",
        vec!["audio_in", "audio_out", "play_stream"],
    )
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    let client = reqwest::Client::new();
    let base = format!("http://{http_addr}");

    // 1. Missing Bearer token -> 401 Unauthorized on both POST and DELETE.
    let png_desk = make_png(480, 320, 64);
    let png_desk_b64 = base64::engine::general_purpose::STANDARD.encode(&png_desk);
    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .json(&json!({ "image_b64": png_desk_b64, "duration_ms": 8000 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let resp = client
        .delete(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 2. Capability gate: Dot2 without `display_image` -> 409 Conflict on POST and DELETE.
    let resp = client
        .post(format!("{base}/api/v0/devices/dot2-plain/display-image"))
        .bearer_auth(&token)
        .json(&json!({ "image_b64": png_desk_b64, "duration_ms": 8000 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let body: Value = resp.json().await.unwrap();
    assert!(body["error"].as_str().unwrap().contains("display_image"));

    let resp = client
        .delete(format!("{base}/api/v0/devices/dot2-plain/display-image"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let body: Value = resp.json().await.unwrap();
    assert!(body["error"].as_str().unwrap().contains("display_image"));

    // 2b. Unknown device -> 404 Not Found on POST and DELETE.
    let resp = client
        .post(format!("{base}/api/v0/devices/unknown-dev/display-image"))
        .bearer_auth(&token)
        .json(&json!({ "image_b64": png_desk_b64, "duration_ms": 8000 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    let resp = client
        .delete(format!("{base}/api/v0/devices/unknown-dev/display-image"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // 3. POST PNG to `esp32-desk` -> delivered exclusively to `esp32-desk` (zero cross-talk).
    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .json(&json!({ "image_b64": png_desk_b64, "format": "png", "duration_ms": 8000 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(body["format"], "png");
    assert_eq!(body["width"], 480);
    assert_eq!(body["height"], 320);
    assert_eq!(body["duration_ms"], 8000);
    let expected_tid = body["task_id"].as_str().unwrap().to_string();

    let frame = read_until_frame(&mut desk_rd, |f| {
        matches!(f, CoreFrame::DisplayImage { .. })
    })
    .await;
    match frame {
        CoreFrame::DisplayImage {
            device,
            task_id,
            format,
            width,
            height,
            image_b64,
            duration_ms,
        } => {
            assert_eq!(device, "esp32-desk");
            assert_eq!(task_id, expected_tid);
            assert_eq!(format, "png");
            assert_eq!(width, 480);
            assert_eq!(height, 320);
            assert_eq!(image_b64, png_desk_b64);
            assert_eq!(duration_ms, 8000);
        }
        other => panic!("unexpected frame: {other:?}"),
    }
    assert_no_display_image_frames(&mut cube_rd, "esp32-cube").await;
    assert_no_display_image_frames(&mut dot_rd, "dot2-plain").await;

    // 4. POST Baseline JPEG (SOF0) to `esp32-desk` via raw `image/jpeg` -> exclusive delivery.
    let jpg_sof0 = make_jpeg(0xC0, 320, 240, 32);
    let resp = client
        .post(format!(
            "{base}/api/v0/devices/esp32-desk/display-image?duration_ms=5000"
        ))
        .bearer_auth(&token)
        .header("content-type", "image/jpeg")
        .body(jpg_sof0.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["format"], "jpeg");
    assert_eq!(body["width"], 320);
    assert_eq!(body["height"], 240);
    assert_eq!(body["duration_ms"], 5000);
    let frame = read_until_frame(&mut desk_rd, |f| {
        matches!(f, CoreFrame::DisplayImage { .. })
    })
    .await;
    assert!(matches!(
        frame,
        CoreFrame::DisplayImage {
            ref device,
            ref format,
            width: 320,
            height: 240,
            duration_ms: 5000,
            ..
        } if device == "esp32-desk" && format == "jpeg"
    ));
    assert_no_display_image_frames(&mut cube_rd, "esp32-cube").await;
    assert_no_display_image_frames(&mut dot_rd, "dot2-plain").await;

    // 5. POST PNG to `esp32-cube` -> delivered exclusively to `esp32-cube` (zero cross-talk).
    let png_cube = make_png(240, 240, 48);
    let png_cube_b64 = base64::engine::general_purpose::STANDARD.encode(&png_cube);
    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-cube/display-image"))
        .bearer_auth(&token)
        .json(&json!({ "image_b64": png_cube_b64, "format": "png", "duration_ms": 6000 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    let cube_tid = body["task_id"].as_str().unwrap().to_string();
    let frame = read_until_frame(&mut cube_rd, |f| {
        matches!(f, CoreFrame::DisplayImage { .. })
    })
    .await;
    assert_eq!(
        frame,
        CoreFrame::DisplayImage {
            device: "esp32-cube".into(),
            task_id: cube_tid,
            format: "png".into(),
            width: 240,
            height: 240,
            image_b64: png_cube_b64,
            duration_ms: 6000,
        }
    );
    assert_no_display_image_frames(&mut desk_rd, "esp32-desk").await;
    assert_no_display_image_frames(&mut dot_rd, "dot2-plain").await;

    // 6. Strict image validation checks (SOF2, oversized dims, <24 B, >512 KiB, >768 KiB, spoof, stuffed 0xFF 0x00).
    let jpg_sof2 = make_jpeg(0xC2, 320, 240, 32);
    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .header("content-type", "image/jpeg")
        .body(jpg_sof2)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body: Value = resp.json().await.unwrap();
    assert!(body["error"].as_str().unwrap().contains("SOF2"));

    let big_dim_png = make_png(481, 320, 16);
    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .header("content-type", "image/png")
        .body(big_dim_png)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    let tall_dim_png = make_png(480, 321, 16);
    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .header("content-type", "image/png")
        .body(tall_dim_png)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    let zero_dim_png = make_png(0, 10, 16);
    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .header("content-type", "image/png")
        .body(zero_dim_png)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .json(&json!({ "image_b64": png_desk_b64, "duration_ms": 499 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .json(&json!({ "image_b64": png_desk_b64, "duration_ms": 60_001 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .header("content-type", "image/png")
        .body(vec![0x89, b'P', b'N', b'G', 0, 0, 0, 0])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    let too_big_png = make_png(480, 320, 512 * 1024);
    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .header("content-type", "image/png")
        .body(too_big_png)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let oversized_body = vec![0x41u8; 768 * 1024 + 128];
    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .header("content-type", "application/json")
        .body(oversized_body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let jpg_b64 = base64::engine::general_purpose::STANDARD.encode(&jpg_sof0);
    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .json(&json!({ "image_b64": jpg_b64, "format": "png" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    let mut bad_stuffed_jpg = vec![0xFF, 0xD8, 0xFF, 0x00, 0x00, 0x04, 0x11, 0x22];
    bad_stuffed_jpg.extend_from_slice(&jpg_sof0[2..]);
    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .header("content-type", "image/jpeg")
        .body(bad_stuffed_jpg)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // None of the rejected validation payloads above may emit frames to any device.
    assert_no_display_image_frames(&mut desk_rd, "esp32-desk").await;
    assert_no_display_image_frames(&mut cube_rd, "esp32-cube").await;
    assert_no_display_image_frames(&mut dot_rd, "dot2-plain").await;

    // 7. DELETE `esp32-desk` -> exclusive `DismissImage` to `esp32-desk` (zero cross-talk).
    let resp = client
        .delete(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    let desk_dismiss_tid = body["task_id"].as_str().unwrap().to_string();
    let frame = read_until_frame(&mut desk_rd, |f| {
        matches!(f, CoreFrame::DismissImage { .. })
    })
    .await;
    assert_eq!(
        frame,
        CoreFrame::DismissImage {
            device: "esp32-desk".into(),
            task_id: desk_dismiss_tid,
        }
    );
    assert_no_display_image_frames(&mut cube_rd, "esp32-cube").await;
    assert_no_display_image_frames(&mut dot_rd, "dot2-plain").await;

    // 8. DELETE `esp32-cube` -> exclusive `DismissImage` to `esp32-cube` (zero cross-talk).
    let resp = client
        .delete(format!("{base}/api/v0/devices/esp32-cube/display-image"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    let cube_dismiss_tid = body["task_id"].as_str().unwrap().to_string();
    let frame = read_until_frame(&mut cube_rd, |f| {
        matches!(f, CoreFrame::DismissImage { .. })
    })
    .await;
    assert_eq!(
        frame,
        CoreFrame::DismissImage {
            device: "esp32-cube".into(),
            task_id: cube_dismiss_tid,
        }
    );
    assert_no_display_image_frames(&mut desk_rd, "esp32-desk").await;
    assert_no_display_image_frames(&mut dot_rd, "dot2-plain").await;

    gw_handle.abort();
    http_handle.abort();
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn display_image_rejects_unauthenticated_lan_gateway_exempt_peers() {
    let tmp = std::env::temp_dir().join(format!(
        "hm-core-test-display-image-lan-exempt-{}",
        hm_core::id::now_ms()
    ));
    let store = Arc::new(Store::open_in_memory().unwrap());
    let state = AppState::new(store, tmp.clone(), MockInject::default(), None);
    let token = state.auth.provision("owner").unwrap();
    state.auth.set_lan_gateway_exempt(true).unwrap();

    // Serve router with a private-LAN ConnectInfo (10.0.0.88) so the middleware
    // executes the non-loopback `lan_gateway_exempt` branch over real HTTP.
    let lan_peer = ConnectInfo(SocketAddr::from(([10, 0, 0, 88], 54321)));
    let app = router(state.clone()).layer(axum::Extension(lan_peer));
    let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let http_handle = tokio::spawn(async move {
        axum::serve(http_listener, app).await.unwrap();
    });

    let gw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_addr = gw_listener.local_addr().unwrap();
    drop(gw_listener);
    let gw_handle = state.start_gateway_listener(gw_addr);
    tokio::time::sleep(Duration::from_millis(40)).await;

    let (mut desk_rd, _desk_wr) = connect_fake_gateway(
        gw_addr,
        "esp32-desk",
        "chd-esp32s3-box-lcd35",
        vec!["audio_in", "audio_out", "play_stream", "display_image"],
    )
    .await;
    tokio::time::sleep(Duration::from_millis(40)).await;

    let client = reqwest::Client::new();
    let base = format!("http://{http_addr}");
    let png = make_png(320, 240, 32);
    let png_b64 = base64::engine::general_purpose::STANDARD.encode(&png);

    // Control checks proving `lan_gateway_exempt = true` is active for this 10.0.0.88 peer
    // AND that `esp32-desk` (connected on 127.0.0.1) is loopback-protected:
    // (a) An everyday allowlisted route (`GET /api/v0/status`) succeeds unauthenticated.
    let resp = client
        .get(format!("{base}/api/v0/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    // (b) An everyday device route (`PUT /api/v0/devices/esp32-desk/mute`) passes the
    //     middleware allowlist but is rejected by `reject_lan_exempt_loopback_device`.
    let resp = client
        .put(format!("{base}/api/v0/devices/esp32-desk/mute"))
        .json(&json!({ "muted": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let body: Value = resp.json().await.unwrap();
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("loopback speaker device"),
        "expected loopback isolation rejection, got: {body}"
    );

    // Unauthenticated private-LAN POST & DELETE MUST be rejected with 401 even when
    // `lan_gateway_exempt = true` (not in everyday allowlist + loopback isolation).
    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .json(&json!({ "image_b64": png_b64, "duration_ms": 5000 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let resp = client
        .delete(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    assert_no_display_image_frames(&mut desk_rd, "esp32-desk").await;

    // With valid admin Bearer token from the same private-LAN peer -> 200 OK.
    let resp = client
        .post(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .json(&json!({ "image_b64": png_b64, "duration_ms": 5000 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let frame = read_until_frame(&mut desk_rd, |f| {
        matches!(f, CoreFrame::DisplayImage { .. })
    })
    .await;
    assert!(matches!(
        frame,
        CoreFrame::DisplayImage { ref device, width: 320, height: 240, .. } if device == "esp32-desk"
    ));

    let resp = client
        .delete(format!("{base}/api/v0/devices/esp32-desk/display-image"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let frame = read_until_frame(&mut desk_rd, |f| {
        matches!(f, CoreFrame::DismissImage { .. })
    })
    .await;
    assert!(matches!(
        frame,
        CoreFrame::DismissImage { ref device, .. } if device == "esp32-desk"
    ));

    gw_handle.abort();
    http_handle.abort();
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn esp32_fixed_wakenet_keyword_admitted_out_of_box_and_respects_overrides() {
    let tmp = std::env::temp_dir().join(format!("hm-esp32-wake-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let store = Arc::new(Store::open(&tmp.join("hm.db")).unwrap());
    let state = AppState::new(store.clone(), tmp.clone(), MockInject::default(), None);

    let gw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_addr = gw_listener.local_addr().unwrap();
    drop(gw_listener);
    let gw_handle = state.start_gateway_listener(gw_addr);
    tokio::time::sleep(Duration::from_millis(40)).await;

    let app = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let http_handle = tokio::spawn(async move {
        axum::serve(http_listener, app).await.unwrap();
    });

    // Connect a real `home-mate-gateway-esp32` device (flashed with fixed WakeNet9
    // "你好小智") against a fresh hm-core whose default wake word is "你好小瑞".
    let (_esp_rd, mut esp_wr) = connect_fake_gateway(
        gw_addr,
        "esp32s3-wake1",
        "chd-esp32s3-box-lcd35",
        vec![
            "audio_in",
            "audio_out",
            "play_stream",
            "remote_mute",
            "display_image",
        ],
    )
    .await;

    // Emit GatewayFrame::Keyword { keyword: "你好小智" } with zero manual reflex config.
    let kw_frame = GatewayFrame::Keyword {
        device: "esp32s3-wake1".into(),
        origin: Default::default(),
        ts: 1_700_000_001_000,
        seq: 1,
        keyword: "你好小智".into(),
        fed_ms: Some(1200),
        self_heard: false,
        class: None,
        rms_dbfs: Some(-22.0),
        snr_db: None,
        lag_ms: Some(80),
        bundle_id: None,
        kws_generation: None,
        kws_tier: None,
        wake_dur_ms: None,
        max_gap_ms: None,
        l2_passed: None,
    };
    let mut line = serde_json::to_string(&kw_frame).unwrap();
    line.push('\n');
    esp_wr.write_all(line.as_bytes()).await.unwrap();

    // Poll `/api/v0/voice/events` until the keyword is processed — it MUST NOT be
    // dropped as `not_in_reflex_table` and MUST open a wake session on esp32s3-wake1.
    let client = reqwest::Client::new();
    let base = format!("http://{http_addr}");
    let mut admitted = false;
    let mut last_events = Value::Null;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let resp: Value = client
            .get(format!("{base}/api/v0/voice/events?since=0&limit=100"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        last_events = resp.clone();
        if let Some(evts) = resp["events"].as_array() {
            assert!(
                !evts.iter().any(|e| {
                    e["device"] == "esp32s3-wake1"
                        && e["kind"] == "keyword_ignored"
                        && e["reason"] == "not_in_reflex_table"
                }),
                "ESP32 fixed WakeNet9 keyword must not be ignored as not_in_reflex_table: {evts:?}"
            );
            if evts.iter().any(|e| {
                e["device"] == "esp32s3-wake1"
                    && (e["kind"] == "session_opened"
                        || e["kind"] == "keyword_wake"
                        || e["kind"] == "wake_ack")
            }) {
                admitted = true;
                break;
            }
        }
    }
    assert!(
        admitted,
        "expected ESP32 WakeNet9 '你好小智' to open wake session out of the box; events={last_events}"
    );

    // Explicit per-device `wake_words` override on esp32s3-wake1 MUST still take precedence
    // and reject non-matching keywords.
    let resp = client
        .put(format!("{base}/api/v0/mode/esp32s3-wake1"))
        .json(&json!({ "wake_words": ["你好高达"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let kw_other = GatewayFrame::Keyword {
        device: "esp32s3-wake1".into(),
        origin: Default::default(),
        ts: 1_700_000_005_000,
        seq: 2,
        keyword: "你好小智".into(),
        fed_ms: Some(4000),
        self_heard: false,
        class: None,
        rms_dbfs: Some(-22.0),
        snr_db: None,
        lag_ms: Some(80),
        bundle_id: None,
        kws_generation: None,
        kws_tier: None,
        wake_dur_ms: None,
        max_gap_ms: None,
        l2_passed: None,
    };
    let mut line2 = serde_json::to_string(&kw_other).unwrap();
    line2.push('\n');
    esp_wr.write_all(line2.as_bytes()).await.unwrap();

    let mut rejected_after_override = false;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let resp: Value = client
            .get(format!("{base}/api/v0/voice/events?since=0&limit=200"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if let Some(evts) = resp["events"].as_array() {
            if evts.iter().any(|e| {
                e["device"] == "esp32s3-wake1"
                    && e["kind"] == "keyword_ignored"
                    && e["reason"] == "not_in_reflex_table"
            }) {
                rejected_after_override = true;
                break;
            }
        }
    }
    assert!(
        rejected_after_override,
        "explicit device_overrides.wake_words must still reject non-matching ESP32 keywords"
    );

    gw_handle.abort();
    http_handle.abort();
    let _ = std::fs::remove_dir_all(&tmp);
}
