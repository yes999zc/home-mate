//! Integration test for the P1-1 `media_duck_db` delivery: a mock Gateway
//! (`config_apply_v2`) must receive the persisted per-unit duck depth on the
//! wire, updated flat PUTs must re-deliver it, and an unresolved depth must
//! be OMITTED from the `ConfigBlock::Acoustics` payload (never nulled), so
//! the gateway keeps its persisted value instead of overwriting it.
//!
//! Helpers mirror the minimal mock-gateway subset of `gateway_config_v2.rs`
//! (kept separate to respect the per-file line gate).

use hm_core::api::AppState;
use hm_core::gateway::{ConfigBlock, ConfigReceiptStatus, CoreFrame, GatewayFrame, HelloDevice};
use hm_core::store::Store;
use hm_core::tool::mocks::MockInject;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

struct TempDir(std::path::PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn make_app() -> (TempDir, Arc<AppState>) {
    let dir = std::env::temp_dir().join(format!("hm_gw_duck_test_{}", hm_core::id::next("T")));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(Store::open(&dir.join("hm.db")).unwrap());
    let state = AppState::with_overrides(
        store,
        dir.clone(),
        MockInject::default(),
        None,
        None,
        None,
        None,
    );
    (TempDir(dir), state)
}

async fn connect_mock_gateway(
    state: &Arc<AppState>,
) -> (
    tokio::io::Lines<BufReader<tokio::net::tcp::OwnedReadHalf>>,
    tokio::net::tcp::OwnedWriteHalf,
) {
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = probe.local_addr().unwrap();
    drop(probe);
    let hub = state.hub.clone();
    tokio::spawn(async move {
        let _ = hub.listen(addr).await;
    });

    let stream = loop {
        match TcpStream::connect(addr).await {
            Ok(s) => break s,
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    };
    let (rd, mut wr) = stream.into_split();
    let mut lines = BufReader::new(rd).lines();

    let hello = GatewayFrame::Hello {
        protocol: 2,
        min_protocol: 0,
        supported_versions: vec![0, 2],
        gateway: "mock-gw".into(),
        gateway_version: "0.2.0".into(),
        devices: vec![HelloDevice {
            stable_id: "dot2-d".into(),
            model: "AEOBC".into(),
            firmware: None,
            capabilities: vec![
                "audio_out".into(),
                "config_apply_v2".into(),
                "config_block_kws".into(),
                "config_block_audio_eq".into(),
                "config_block_led".into(),
                "config_block_duplex".into(),
                "config_block_acoustics".into(),
            ],
            audio_profile: "p".into(),
            wifi_ssid: None,
            default_kws_threshold: None,
            default_kws_score: None,
        }],
        aec_tail_ms: None,
        profile_version: None,
        auth_token: None,
    };
    wr.write_all(serde_json::to_string(&hello).unwrap().as_bytes())
        .await
        .unwrap();
    wr.write_all(b"\n").await.unwrap();
    let _ack = lines.next_line().await.unwrap().unwrap();
    let _time = lines.next_line().await.unwrap().unwrap();
    for _ in 0..50 {
        if state.hub.device_exists("dot2-d") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (lines, wr)
}

/// The connect-time default AudioEq apply arrives BEFORE the block this test
/// exercises. Answer it without feeding the test's own bookkeeping.
#[allow(clippy::too_many_arguments)]
async fn answer_boot_audio_eq(
    wr: &mut tokio::net::tcp::OwnedWriteHalf,
    device: String,
    core_node_id: String,
    data_epoch: u64,
    application_id: String,
    operation_id: String,
    desired_revision: u64,
    block_generation: u64,
    block: ConfigBlock,
    schema_version: u32,
    block_hash: String,
    values: serde_json::Value,
    boot: &str,
) {
    send_gw(
        wr,
        &GatewayFrame::ConfigReceipt {
            device,
            core_node_id,
            gateway_boot_id: Some(boot.into()),
            operation_id,
            application_id,
            data_epoch,
            desired_revision,
            block_generation,
            block,
            schema_version,
            block_hash,
            state_revision: Some(1),
            state: ConfigReceiptStatus::Active,
            reason: None,
            persisted_hash: Some("boot-eq".into()),
            active_hash: Some("boot-eq".into()),
            active_values: Some(values),
            evidence: None,
            retryable: false,
            ts: 102,
        },
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn answer_boot_audio_eq_validate(
    wr: &mut tokio::net::tcp::OwnedWriteHalf,
    request_id: String,
    device: String,
    block: ConfigBlock,
    schema_version: u32,
    block_hash: String,
    boot: &str,
) {
    send_gw(
        wr,
        &GatewayFrame::ConfigValidated {
            request_id,
            device,
            block,
            schema_version,
            block_hash,
            ok: true,
            supported: true,
            blockers: Vec::new(),
            state: ConfigReceiptStatus::Validated,
            reason: None,
            retryable: false,
            gateway_boot_id: Some(boot.into()),
            state_revision: Some(1),
            capability_fingerprint: None,
            evidence: None,
            ts: 101,
        },
    )
    .await;
}

async fn send_gw(wr: &mut tokio::net::tcp::OwnedWriteHalf, frame: &GatewayFrame) {
    wr.write_all(serde_json::to_string(frame).unwrap().as_bytes())
        .await
        .unwrap();
    wr.write_all(b"\n").await.unwrap();
}

#[tokio::test]
async fn acoustics_apply_delivers_media_duck_db_and_omits_it_when_unresolved() {
    let (_dir, state) = make_app();
    let app = hm_core::api::router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();

    // 1. Offline PUT with an explicit measured depth: saved_pending honestly.
    let off: serde_json::Value = client
        .put(format!("{base}/api/v0/devices/dot2-d/profile"))
        .json(&json!({
            "acoustic": {
                "volume_cap": 0.8,
                "mix_gain": 1.2,
                "vad_threshold": 0.5,
                "onset_threshold_dbfs": -36.5,
                "media_duck_db": -18.0,
                "mic_gain_offset_db": 2.0
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(off["state"], "saved_pending", "{off}");

    // 2. Connect the mock gateway: reconnect reconciliation must deliver the
    // persisted `media_duck_db` on the wire (P1-1: without delivery the
    // gateway's acoustics apply would null its persisted depth).
    let (mut lines, mut wr) = connect_mock_gateway(&state).await;
    let captured_applies = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let cap_clone = captured_applies.clone();
    let reconciled = Arc::new(tokio::sync::Notify::new());
    let reconciled_tx = reconciled.clone();
    let gw_task = tokio::spawn(async move {
        let mut apply_step = 0usize;
        while let Ok(Some(line)) = lines.next_line().await {
            match serde_json::from_str::<CoreFrame>(&line).unwrap() {
                CoreFrame::ConfigStateGet { request_id, device } => {
                    send_gw(
                        &mut wr,
                        &GatewayFrame::ConfigState {
                            request_id: Some(request_id),
                            device,
                            gateway_boot_id: Some("boot-md".into()),
                            state_revision: Some(apply_step as u64 + 1),
                            capability_fingerprint: Some("fp-md".into()),
                            blocks: vec![],
                            ts: 100,
                        },
                    )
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
                    if block == ConfigBlock::AudioEq {
                        answer_boot_audio_eq_validate(
                            &mut wr,
                            request_id,
                            device,
                            block,
                            schema_version,
                            block_hash,
                            "boot-md",
                        )
                        .await;
                        continue;
                    }
                    send_gw(
                        &mut wr,
                        &GatewayFrame::ConfigValidated {
                            request_id,
                            device,
                            block,
                            schema_version,
                            block_hash,
                            ok: true,
                            supported: true,
                            blockers: vec![],
                            state: ConfigReceiptStatus::Validated,
                            reason: None,
                            retryable: false,
                            gateway_boot_id: Some("boot-md".into()),
                            state_revision: Some(apply_step as u64 + 1),
                            capability_fingerprint: Some("fp-md".into()),
                            evidence: None,
                            ts: 101,
                        },
                    )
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
                    if block == ConfigBlock::AudioEq {
                        answer_boot_audio_eq(
                            &mut wr,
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
                            "boot-md",
                        )
                        .await;
                        continue;
                    }
                    cap_clone.lock().unwrap().push(values.clone());
                    send_gw(
                        &mut wr,
                        &GatewayFrame::ConfigReceipt {
                            device,
                            core_node_id,
                            gateway_boot_id: Some("boot-md".into()),
                            operation_id,
                            application_id,
                            data_epoch,
                            desired_revision,
                            block_generation,
                            block,
                            schema_version,
                            block_hash,
                            state_revision: Some(apply_step as u64 + 2),
                            state: ConfigReceiptStatus::Active,
                            reason: None,
                            persisted_hash: Some("ph".into()),
                            active_hash: Some("ah".into()),
                            active_values: Some(values),
                            evidence: None,
                            retryable: false,
                            ts: 102,
                        },
                    )
                    .await;
                    if apply_step == 0 {
                        reconciled_tx.notify_one();
                    }
                    apply_step += 1;
                    if apply_step == 3 {
                        break;
                    }
                }
                _ => {}
            }
        }
    });

    tokio::time::timeout(Duration::from_secs(5), reconciled.notified())
        .await
        .expect("offline saved_pending acoustics must reconcile upon connect");
    {
        let applies = captured_applies.lock().unwrap();
        assert_eq!(applies.len(), 1, "expected the reconnect reconciliation");
        let recon = &applies[0];
        assert_eq!(recon["media_duck_db"], json!(-18.0), "{recon}");
        assert_eq!(recon["volume_cap"], json!(0.8));
        assert!((recon["mix_gain"].as_f64().unwrap() - 1.2).abs() < 1e-6);
        assert_eq!(recon["onset_threshold_dbfs"], json!(-36.5));
        assert_eq!(recon["mic_gain_offset_db"], json!(2.0));
    }

    // 3. Online flat PUT updates the delivered depth.
    let applied: serde_json::Value = client
        .put(format!("{base}/api/v0/devices/dot2-d/profile"))
        .json(&json!({ "media_duck_db": -9.5 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(applied["state"], "applied", "{applied}");
    assert_eq!(applied["acoustics_pushed"], true, "{applied}");
    assert_eq!(
        applied["acoustic"]["media_duck_db"],
        json!(-9.5),
        "{applied}"
    );
    {
        let applies = captured_applies.lock().unwrap();
        assert_eq!(applies.len(), 2);
        assert_eq!(applies[1]["media_duck_db"], json!(-9.5), "{}", applies[1]);
    }

    // 4. Full-object PUT without the key (slice default OFF for dot2-d):
    // the wire payload OMITS `media_duck_db` so the gateway keeps its
    // persisted depth instead of overwriting it to null.
    let cleared: serde_json::Value = client
        .put(format!("{base}/api/v0/devices/dot2-d/profile"))
        .json(&json!({
            "acoustic": {
                "volume_cap": 0.8,
                "mix_gain": 1.2,
                "vad_threshold": 0.5,
                "onset_threshold_dbfs": -36.5,
                "mic_gain_offset_db": 2.0
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cleared["state"], "applied", "{cleared}");
    assert_eq!(
        cleared["acoustic"]["media_duck_db"],
        serde_json::Value::Null,
        "{cleared}"
    );
    {
        let applies = captured_applies.lock().unwrap();
        assert_eq!(applies.len(), 3);
        assert!(
            applies[2].get("media_duck_db").is_none(),
            "unresolved depth must be omitted, not nulled: {}",
            applies[2]
        );
    }

    gw_task.await.unwrap();
    server.abort();
}
