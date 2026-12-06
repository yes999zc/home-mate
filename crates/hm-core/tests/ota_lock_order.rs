//! Lock-order deadlock regression (R1 field blocker #2, serial-136, 2026-12-05).
//!
//! The merged OTA loop had an ABBA inversion: `OtaService::apply` acquired
//! `ota.inner` and THEN `hub.state` (the one-time-token peer-IP lookup), while
//! the hub reader processes every frame — progress frames included — holding
//! `hub.state`. The real producer echoes the COMMAND's target code on the
//! first `downloading` frame, arriving while a console status poll sits on the
//! other lock. Five tokio workers later the whole core is a futex parking lot.
//!
//! This test reproduces the exact producer/poller concurrency (real router +
//! real hub TCP + a gateway that answers `ota_upgrade` with an immediate
//! `downloading` echo, and a concurrent 50 ms status poller) and asserts the
//! API keeps serving and the state machine advances to `device_downloading`.
//!
//! Failure mode is bounded: the poller and a watchdog run on plain OS threads
//! with hard deadlines, so a reproduced deadlock FAILS the test binary
//! (process exit 101) instead of hanging CI.

use hm_core::api::{router, AppState};
use hm_core::gateway::{GatewayFrame, HelloDevice};
use hm_core::tool::mocks::MockInject;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// Minimal but structurally honest APK (core byte-scan requirements).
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

/// Hard watchdog: if the scenario has not completed within the deadline, a
/// reproduced deadlock is reported and the test binary fails immediately.
/// (A fully wedged multi-thread runtime cannot fire its own timers, so the
/// watchdog must live on an OS thread outside tokio.)
fn start_watchdog(deadline_secs: u64) {
    let deadline_secs: u64 = std::env::var("WEDGE_DEADLINE_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(deadline_secs);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(deadline_secs));
        eprintln!(
            "DEADLOCK REPRODUCED: OTA apply/status wedge did not complete within {deadline_secs}s \
             — all endpoints wedged while the gateway echoes progress frames"
        );
        std::process::exit(101);
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 5)]
async fn apply_with_progress_echo_and_concurrent_status_polls_never_deadlocks() {
    start_watchdog(60);
    // Panics inside spawned tasks are captured by the test harness and never
    // printed while the test hangs — route them straight to stderr instead.
    std::panic::set_hook(Box::new(|info| {
        eprintln!("TASK PANIC: {info}");
        eprintln!(
            "TASK PANIC BACKTRACE:\n{}",
            std::backtrace::Backtrace::force_capture()
        );
    }));
    eprintln!("MARK: test body entered");
    let with_echo = std::env::var("WEDGE_ECHO").is_ok();
    eprintln!("MARK: echo={with_echo}");

    eprintln!("MARK: opening store");
    let store = Arc::new(hm_core::store::Store::open_in_memory().unwrap());
    let data_dir = std::env::temp_dir().join(format!("hm-ota-lock-{}", hm_core::id::next("d")));
    std::fs::create_dir_all(&data_dir).unwrap();
    let state = AppState::new(store, data_dir.clone(), MockInject::default(), None);

    // Real middleware + ConnectInfo on loopback.
    let app = router(state.clone()).into_make_service_with_connect_info::<std::net::SocketAddr>();
    let api_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_base = format!("http://{}", api_listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(api_listener, app).await.unwrap() });

    // Real hub TCP listener + fake gateway (loopback peer).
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
        let resp = client_post_multipart(&api_base, form).await;
        if resp.status().as_u16() == 200 {
            let body: Value = resp.json().await.unwrap();
            artifact_id = Some(body["artifact_id"].as_str().unwrap().to_string());
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let artifact_id = artifact_id.expect("artifact upload must succeed after admission");

    // Concurrent 50 ms status poller on a plain OS thread with its own
    // blocking client: survives (and observes) even a fully wedged runtime.
    static DOWNLOADING_SEEN: AtomicBool = AtomicBool::new(false);
    static POLL_TIMEOUTS: AtomicU64 = AtomicU64::new(0);
    static POLL_OK: AtomicU64 = AtomicU64::new(0);
    static STOP_POLLER: AtomicBool = AtomicBool::new(false);
    let status_url = format!("{api_base}/api/v0/devices/r1-study/ota/status");
    let poller = Some(std::thread::spawn(move || {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let mut last_state = String::new();
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline && !STOP_POLLER.load(Ordering::Relaxed) {
            match client.get(&status_url).send() {
                Ok(resp) if resp.status().as_u16() == 200 => {
                    POLL_OK.fetch_add(1, Ordering::Relaxed);
                    if let Ok(body) = resp.json::<Value>() {
                        last_state = body["state"].as_str().unwrap_or_default().to_string();
                        if last_state == "device_downloading" {
                            DOWNLOADING_SEEN.store(true, Ordering::Relaxed);
                        }
                    }
                }
                _ => {
                    POLL_TIMEOUTS.fetch_add(1, Ordering::Relaxed);
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        last_state
    }));

    eprintln!("MARK: about to apply");
    // DISPATCH, then the gateway echoes the real producer's first frame
    // immediately: downloading(0, null, <target code>).
    let apply = tokio::time::timeout(
        Duration::from_secs(5),
        client_post_apply(&api_base, &artifact_id, 454),
    )
    .await
    .expect("apply must not hang against concurrent status polls");
    assert_eq!(
        apply.status().as_u16(),
        200,
        "apply must be accepted: {}",
        apply.text().await.unwrap_or_default()
    );

    // Read core-sent lines until the ota_upgrade frame, then echo the
    // REAL producer's first progress frame back immediately.
    loop {
        line.clear();
        let n = tokio::time::timeout(Duration::from_secs(5), gateway_frames.read_line(&mut line))
            .await
            .expect("frame timeout while waiting for ota_upgrade")
            .unwrap();
        assert!(n > 0, "connection closed before ota_upgrade flushed");
        if line.contains("ota_upgrade") {
            break;
        }
    }
    let echo = json!({
        "type": "ota_progress",
        "stage": "downloading",
        "percent": 0,
        "error": null,
        "version_code": 454,
    });
    gw_wr
        .write_all(serde_json::to_string(&echo).unwrap().as_bytes())
        .await
        .unwrap();
    gw_wr.write_all(b"\n").await.unwrap();

    // State machine must advance through downloading on the real echo...
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline && !DOWNLOADING_SEEN.load(Ordering::Relaxed) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        DOWNLOADING_SEEN.load(Ordering::Relaxed),
        "status must observe device_downloading from the real producer echo"
    );

    // ...and keep serving for the rest of the window (≥5 s of contention).
    tokio::time::sleep(Duration::from_secs(3)).await;

    STOP_POLLER.store(true, Ordering::Relaxed);
    let last_state = if let Some(handle) = poller {
        handle.join().expect("poller thread must not panic")
    } else {
        String::new()
    };
    assert_eq!(
        POLL_TIMEOUTS.load(Ordering::Relaxed),
        0,
        "status polls must NEVER time out (observed state: {last_state})"
    );
    assert!(
        POLL_OK.load(Ordering::Relaxed) >= 20,
        "expected sustained serving (≥20 polls), got {}",
        POLL_OK.load(Ordering::Relaxed)
    );

    accept.abort();
    let _ = std::fs::remove_dir_all(&data_dir);
}

async fn client_post_multipart(
    api_base: &str,
    form: reqwest::multipart::Form,
) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{api_base}/api/v0/ota/artifacts"))
        .multipart(form)
        .send()
        .await
        .unwrap()
}

async fn client_post_apply(
    api_base: &str,
    artifact_id: &str,
    version_code: u32,
) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{api_base}/api/v0/devices/r1-study/ota/apply"))
        .json(&json!({ "artifact_id": artifact_id, "version_code": version_code }))
        .send()
        .await
        .unwrap()
}
