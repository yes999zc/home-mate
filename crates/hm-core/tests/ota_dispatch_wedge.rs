//! Field-wedge regression (R1 serial-136, 2026-12-05): an OTA apply dispatched
//! to a gateway connection that NEVER reads again must (1) keep the ENTIRE
//! management API serving — the field failure killed auth/mode/status within
//! seconds of a successful apply response — and (2) still flush the
//! `ota_upgrade` command frame south. This pins the dispatch path as
//! non-blocking end to end: the command is enqueued with `try_send` (bounded,
//! never awaited) and the frame write belongs to the hub writer task, so a
//! slow or wedged gateway reader can never stall an HTTP worker.
//!
//! Network stays on loopback.

use hm_core::api::{router, AppState};
use hm_core::gateway::{GatewayFrame, HelloDevice};
use hm_core::tool::mocks::MockInject;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// Minimal but structurally honest APK: ZIP magic + `AndroidManifest.xml` +
/// binary-AXML package string (UTF-16LE) — exactly what the core byte-scan
/// requires of an upload.
fn apk_fixture() -> Vec<u8> {
    let mut apk = Vec::new();
    apk.extend_from_slice(b"PK\x03\x04");
    apk.extend_from_slice(&[0u8; 22]);
    apk.extend_from_slice(b"AndroidManifest.xml");
    for u in "homes.mymate.gateway".encode_utf16() {
        apk.extend_from_slice(&u.to_le_bytes());
    }
    apk.extend_from_slice(&[0xABu8; 256]);
    apk
}

#[tokio::test]
async fn ota_apply_keeps_api_serving_and_flushes_frame_to_a_silent_gateway() {
    let store = Arc::new(hm_core::store::Store::open_in_memory().unwrap());
    let data_dir = std::env::temp_dir().join(format!("hm-ota-wedge-{}", hm_core::id::next("d")));
    std::fs::create_dir_all(&data_dir).unwrap();
    let state = AppState::new(store, data_dir.clone(), MockInject::default(), None);

    // Management API with the REAL middleware + ConnectInfo on loopback.
    let app = router(state.clone()).into_make_service_with_connect_info::<std::net::SocketAddr>();
    let api_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_base = format!("http://{}", api_listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(api_listener, app).await.unwrap() });
    let client = reqwest::Client::new();

    // Gateway northbound connection: the hub serves it; the simulated peer is
    // loopback, so pairing is not required.
    let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_addr = gw_listener.local_addr().unwrap();
    let hub = state.hub.clone();
    let accept = tokio::spawn(async move {
        let (stream, _) = gw_listener.accept().await.unwrap();
        let simulated_peer: std::net::SocketAddr = "127.0.0.1:45001".parse().unwrap();
        let _ = hub
            .serve_connection_from(stream, Some(simulated_peer))
            .await;
    });
    let gw = TcpStream::connect(gw_addr).await.unwrap();
    let (gw_rd, mut gw_wr) = gw.into_split();
    let hello = GatewayFrame::Hello {
        protocol: 2,
        min_protocol: 0,
        supported_versions: vec![0, 2],
        gateway: "fake-r1-study".into(),
        gateway_version: "9.9.9".into(),
        devices: vec![HelloDevice {
            stable_id: "r1-study".into(),
            model: "r1".into(),
            firmware: Some("9.9.9".into()),
            capabilities: vec!["ota_self_install".into(), "play_stream".into()],
            audio_profile: "default".into(),
            wifi_ssid: None,
            default_kws_threshold: None,
            default_kws_score: None,
        }],
        aec_tail_ms: None,
        profile_version: None,
        auth_token: None,
    };
    gw_wr
        .write_all(serde_json::to_string(&hello).unwrap().as_bytes())
        .await
        .unwrap();
    gw_wr.write_all(b"\n").await.unwrap();
    let mut gateway_frames = BufReader::new(gw_rd);
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(5), gateway_frames.read_line(&mut line))
        .await
        .expect("HelloAck timeout")
        .unwrap();
    assert!(line.contains("hello_ack"), "expected HelloAck, got {line}");

    // Upload the artifact once the gateway/device is admitted.
    let fixture = apk_fixture();
    let mut artifact_id: Option<String> = None;
    for _ in 0..40 {
        let form = reqwest::multipart::Form::new().part(
            "file",
            reqwest::multipart::Part::bytes(fixture.clone()).file_name("r1.apk"),
        );
        let resp = client
            .post(format!("{api_base}/api/v0/ota/artifacts"))
            .multipart(form)
            .send()
            .await
            .unwrap();
        if resp.status().as_u16() == 200 {
            let body: Value = resp.json().await.unwrap();
            artifact_id = Some(body["artifact_id"].as_str().unwrap().to_string());
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let artifact_id = artifact_id.expect("artifact upload must succeed after admission");

    // DISPATCH: from here the gateway reads NOTHING (a wedged/slow reader).
    let apply = tokio::time::timeout(
        Duration::from_secs(5),
        client
            .post(format!("{api_base}/api/v0/devices/r1-study/ota/apply"))
            .json(&json!({ "artifact_id": artifact_id, "version_code": 454 }))
            .send(),
    )
    .await
    .expect("apply must not hang even against a silent gateway")
    .unwrap();
    assert_eq!(
        apply.status().as_u16(),
        200,
        "apply must be accepted: {}",
        apply.text().await.unwrap_or_default()
    );

    // FIELD WEDGE GUARD: while the gateway stays silent, the ENTIRE API keeps
    // serving — auth (shares nothing with OTA state), mode, and OTA status.
    for _ in 0..5 {
        for path in [
            "/api/v0/auth",
            "/api/v0/mode",
            "/api/v0/devices/r1-study/ota/status",
        ] {
            let resp = tokio::time::timeout(
                Duration::from_secs(2),
                client.get(format!("{api_base}{path}")).send(),
            )
            .await
            .expect("API must not hang while a dispatched OTA is pending")
            .unwrap();
            assert_eq!(
                resp.status().as_u16(),
                200,
                "{path} must keep serving while the gateway is silent"
            );
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    // The command frame must have flushed SOUTH despite the silent reader.
    loop {
        line.clear();
        let n = tokio::time::timeout(Duration::from_secs(5), gateway_frames.read_line(&mut line))
            .await
            .expect("ota_upgrade frame timeout")
            .unwrap();
        assert!(
            n > 0,
            "gateway connection closed before ota_upgrade flushed"
        );
        if line.contains("ota_upgrade") {
            break;
        }
    }
    let frame: Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(frame["type"], "ota_upgrade");
    assert!(
        frame["url"]
            .as_str()
            .is_some_and(|u| u.contains("/ota/file/")),
        "one-time download URL expected in {frame}"
    );
    assert_eq!(frame["version_code"], 454);

    // Gateway STILL silent: the API must still be alive.
    for path in ["/api/v0/auth", "/api/v0/devices/r1-study/ota/status"] {
        let resp = tokio::time::timeout(
            Duration::from_secs(2),
            client.get(format!("{api_base}{path}")).send(),
        )
        .await
        .expect("API must not hang after the frame flushed")
        .unwrap();
        assert_eq!(resp.status().as_u16(), 200, "{path} must still serve");
    }

    accept.abort();
    let _ = std::fs::remove_dir_all(&data_dir);
}
