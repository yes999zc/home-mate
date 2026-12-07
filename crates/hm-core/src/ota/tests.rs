//! Contract v0.36 acceptance tests for the OTA loop: state machine, artifact
//! validation, one-time tokens, streaming sha256 verification, and cache LRU.
//! Network stays on localhost.

use super::*;
use crate::gateway::ota::test_support::{attach_single_device_gateway, insert_device};
use crate::gateway::DeviceHub;
use crate::store::Store;
use sha2::Digest;
use std::path::PathBuf;
use std::sync::Arc;

struct TestEnv {
    service: Arc<OtaService>,
    hub: Arc<DeviceHub>,
    data_dir: PathBuf,
}

fn env_with(device: &str, caps: &[&str], online: bool) -> TestEnv {
    let hub = DeviceHub::new();
    attach_single_device_gateway(&hub, 1, device, caps, online);
    let data_dir = std::env::temp_dir().join(format!("hm-ota-test-{}", crate::id::next("d")));
    std::fs::create_dir_all(&data_dir).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let service = OtaService::new(hub.clone(), store, &data_dir);
    service.set_stage_timeout_ms(80);
    TestEnv {
        service,
        hub,
        data_dir,
    }
}

fn put_artifact(env: &TestEnv, tag: &[u8]) -> OtaArtifact {
    // Artifacts must pass APK validation, so the payload is a minimal valid
    // fixture whose filler bytes carry the test tag (distinct sha per call).
    let mut content = apk_fixture("homes.mymate.gateway", 128);
    content.extend_from_slice(tag);
    let staged = env
        .data_dir
        .join(format!("staged-{}.tmp", crate::id::next("s")));
    std::fs::write(&staged, &content).unwrap();
    let sha = format!("{:x}", Sha256::digest(&content));
    env.service
        .ingest_upload(&staged, content.len() as u64, sha, None)
        .unwrap()
}

// --- state machine -------------------------------------------------------------

/// The REAL producer sequence (Android `OtaUpgradeManager`): EVERY progress
/// frame echoes the COMMAND's target version_code — including the very first
/// `downloading` frame. That echo must never be read as an installed-package
/// readback: `Done` comes only from the post-reboot hello readback in
/// `on_device_joined`.
#[tokio::test]
async fn apply_moves_through_stages_and_reconnect_readback_derives_done() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"apk-bytes-1");
    let receipt = env
        .service
        .apply("r1-a", &artifact.artifact_id, Some(42))
        .unwrap();
    assert!(receipt.url.contains("/ota/file/otadl"));
    assert_eq!(env.service.status("r1-a").state, OtaState::Pushing);

    // Real producer shape: downloading with percent AND the target code.
    env.service
        .on_progress("r1-a", "downloading", Some(10), None, Some(42));
    assert_eq!(
        env.service.status("r1-a").state,
        OtaState::DeviceDownloading,
        "an echo of the target code on `downloading` must NOT mean done"
    );
    assert_eq!(env.service.status("r1-a").percent, Some(10));

    env.service
        .on_progress("r1-a", "verifying", Some(60), None, Some(42));
    assert_eq!(env.service.status("r1-a").state, OtaState::DeviceVerifying);

    env.service
        .on_progress("r1-a", "installing", Some(95), None, Some(42));
    assert_eq!(env.service.status("r1-a").state, OtaState::DeviceInstalling);

    // Package replace restarts the gateway: the drop is the reboot.
    env.service.on_device_left("r1-a");
    assert_eq!(env.service.status("r1-a").state, OtaState::AwaitingReboot);

    // Reconnect readback >= target => done (never a gateway "done" frame).
    test_support_set_vc(&env, 1, 42);
    env.service.on_device_joined("r1-a");
    let status = env.service.status("r1-a");
    assert_eq!(status.state, OtaState::Done);
    assert_eq!(status.version_code, Some(42));
    assert_eq!(status.target_version_code, Some(42));
    cleanup(&env);
}

/// The auditor's first-hand probe, pinned: the FIRST `downloading` frame
/// `(percent=0, error=null, version_code=<target>)` must leave the machine
/// in `device_downloading` — `awaiting_reboot` must stay reachable, and the
/// post-reboot readback in `on_device_joined` is the only `done` path.
#[tokio::test]
async fn first_downloading_frame_carrying_the_target_code_is_not_done() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"probe-apk");
    env.service
        .apply("r1-a", &artifact.artifact_id, Some(454))
        .unwrap();
    env.service
        .on_progress("r1-a", "downloading", Some(0), None, Some(454));
    assert_eq!(
        env.service.status("r1-a").state,
        OtaState::DeviceDownloading
    );

    // A hung device that keeps echoing the target code stays honest.
    env.service
        .on_progress("r1-a", "downloading", Some(0), None, Some(454));
    env.service.sweep();
    assert_ne!(env.service.status("r1-a").state, OtaState::Done);

    // And the device-side flow still reaches done ONLY via the reconnect.
    env.service
        .on_progress("r1-a", "verifying", Some(80), None, Some(454));
    env.service
        .on_progress("r1-a", "installing", Some(100), None, Some(454));
    assert_eq!(env.service.status("r1-a").state, OtaState::DeviceInstalling);
    env.service.on_device_left("r1-a");
    assert_eq!(env.service.status("r1-a").state, OtaState::AwaitingReboot);
    test_support_set_vc(&env, 1, 454);
    env.service.on_device_joined("r1-a");
    assert_eq!(env.service.status("r1-a").state, OtaState::Done);
    cleanup(&env);
}

fn test_support_set_vc(env: &TestEnv, generation: u64, vc: u32) {
    crate::gateway::ota::test_support::set_gateway_version_code(&env.hub, generation, vc);
}

#[tokio::test]
async fn reconnect_with_older_version_code_fails_explicitly() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"apk-bytes-2");
    env.service
        .apply("r1-a", &artifact.artifact_id, Some(42))
        .unwrap();
    env.service
        .on_progress("r1-a", "installing", Some(100), None, Some(42));
    env.service.on_device_left("r1-a");
    test_support_set_vc(&env, 1, 41);
    env.service.on_device_joined("r1-a");
    let status = env.service.status("r1-a");
    assert_eq!(status.state, OtaState::Failed);
    assert!(status.error.unwrap().contains("expected >= 42"));
    cleanup(&env);
}

#[tokio::test]
async fn transient_reconnect_during_downloading_does_not_fail_ota() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"apk-transient-blip");
    env.service
        .apply("r1-a", &artifact.artifact_id, Some(455))
        .unwrap();
    env.service
        .on_progress("r1-a", "downloading", Some(30), None, Some(455));
    // Old gateway (454) briefly drops TCP and reconnects while download thread
    // is still running: must stay DeviceDownloading, never Failed.
    env.service
        .on_device_joined_with_version_code("r1-a", Some(454));
    assert_eq!(
        env.service.status("r1-a").state,
        OtaState::DeviceDownloading
    );
    // Same guard during verifying.
    env.service
        .on_progress("r1-a", "verifying", Some(90), None, Some(455));
    env.service
        .on_device_joined_with_version_code("r1-a", Some(454));
    assert_eq!(env.service.status("r1-a").state, OtaState::DeviceVerifying);
    // Once installing -> reboot -> new 455 joins, it completes cleanly.
    env.service
        .on_progress("r1-a", "installing", Some(100), None, Some(455));
    env.service.on_device_left("r1-a");
    assert_eq!(env.service.status("r1-a").state, OtaState::AwaitingReboot);
    env.service
        .on_device_joined_with_version_code("r1-a", Some(455));
    assert_eq!(env.service.status("r1-a").state, OtaState::Done);
    cleanup(&env);
}

#[tokio::test]
async fn transient_reconnect_during_downloading_does_not_falsely_complete_same_version() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"apk-same-vc");
    env.service
        .apply("r1-a", &artifact.artifact_id, Some(455))
        .unwrap();
    env.service
        .on_progress("r1-a", "downloading", Some(20), None, Some(455));
    // Same-version reinstall (455 -> 455): a TCP blip during download must NOT
    // prematurely mark Done before installing + reboot.
    env.service
        .on_device_joined_with_version_code("r1-a", Some(455));
    assert_eq!(
        env.service.status("r1-a").state,
        OtaState::DeviceDownloading
    );
    env.service
        .on_progress("r1-a", "installing", Some(100), None, Some(455));
    env.service.on_device_left("r1-a");
    env.service
        .on_device_joined_with_version_code("r1-a", Some(455));
    assert_eq!(env.service.status("r1-a").state, OtaState::Done);
    cleanup(&env);
}

#[tokio::test]
async fn device_joined_version_code_payload_avoids_hub_lookup_race() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"apk-no-toctou");
    env.service
        .apply("r1-a", &artifact.artifact_id, Some(455))
        .unwrap();
    env.service
        .on_progress("r1-a", "installing", Some(100), None, Some(455));
    env.service.on_device_left("r1-a");
    // Even if hub.state has no cached version_code (e.g. connection already
    // churned before the event pump processed DeviceJoined), the event payload
    // itself completes Done.
    env.service
        .on_device_joined_with_version_code("r1-a", Some(455));
    assert_eq!(env.service.status("r1-a").state, OtaState::Done);
    assert_eq!(env.service.status("r1-a").version_code, Some(455));
    cleanup(&env);
}

#[tokio::test]
async fn silence_timeout_fails_any_in_flight_state_and_unblocks_reapply() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"apk-bytes-3");
    env.service
        .apply("r1-a", &artifact.artifact_id, Some(9))
        .unwrap();
    // Timeout budget is 80 ms in tests; the sweep tick is 10 s, so sweep
    // directly for determinism.
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    env.service.sweep();
    let status = env.service.status("r1-a");
    assert_eq!(status.state, OtaState::Failed);
    assert!(status.error.unwrap().contains("timeout"));
    let receipt = env.service.apply("r1-a", &artifact.artifact_id, Some(9));
    assert!(receipt.is_ok(), "failed state must allow re-apply");
    cleanup(&env);
}

#[tokio::test]
async fn sweep_timeout_in_installing_then_late_hello_completes_done() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"late-done-apk");
    env.service
        .apply("r1-a", &artifact.artifact_id, Some(455))
        .unwrap();
    env.service
        .on_progress("r1-a", "installing", Some(100), None, Some(455));
    env.service.set_install_stage_timeout_ms(60);
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    env.service.sweep();
    let status = env.service.status("r1-a");
    assert_eq!(status.state, OtaState::Failed);
    assert!(status.error.as_deref().unwrap_or("").contains("timeout"));

    // Late gen-2 hello carrying vc >= target promotes sweep-timeout failure to Done.
    env.service
        .on_device_joined_with_version_code("r1-a", Some(455));
    let status = env.service.status("r1-a");
    assert_eq!(status.state, OtaState::Done);
    assert_eq!(status.version_code, Some(455));
    assert_eq!(status.error, None);
    cleanup(&env);
}

#[tokio::test]
async fn real_gateway_failure_never_promoted_by_late_hello() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"real-fail-apk");
    env.service
        .apply("r1-a", &artifact.artifact_id, Some(455))
        .unwrap();
    env.service
        .on_progress("r1-a", "installing", Some(100), None, Some(455));
    env.service.on_progress(
        "r1-a",
        "failed",
        None,
        Some("install_failed:unexpected".into()),
        Some(455),
    );
    assert_eq!(env.service.status("r1-a").state, OtaState::Failed);

    // Even if the gateway later reconnects with vc >= target, a real failure stays Failed.
    env.service
        .on_device_joined_with_version_code("r1-a", Some(455));
    let status = env.service.status("r1-a");
    assert_eq!(status.state, OtaState::Failed);
    assert_eq!(status.error.as_deref(), Some("install_failed:unexpected"));
    cleanup(&env);
}

#[tokio::test]
async fn pre_install_timeout_never_promoted_by_same_version_hello() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"pre-install-timeout-apk");
    env.service
        .apply("r1-a", &artifact.artifact_id, Some(455))
        .unwrap();
    env.service
        .on_progress("r1-a", "downloading", Some(15), None, Some(455));
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    env.service.sweep();
    assert_eq!(env.service.status("r1-a").state, OtaState::Failed);

    // Download never reached installing: same-version reconnect must NOT mark Done.
    env.service
        .on_device_joined_with_version_code("r1-a", Some(455));
    assert_eq!(env.service.status("r1-a").state, OtaState::Failed);
    cleanup(&env);
}

#[tokio::test]
async fn install_stage_uses_wider_900s_timeout_than_download_stage() {
    assert_eq!(DEVICE_STAGE_TIMEOUT_MS, 300_000);
    assert_eq!(DEVICE_INSTALL_STAGE_TIMEOUT_MS, 900_000);

    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"wide-window-apk");
    env.service
        .apply("r1-a", &artifact.artifact_id, Some(455))
        .unwrap();
    env.service
        .on_progress("r1-a", "installing", Some(100), None, Some(455));
    // stage_timeout_ms is 80ms in env_with, while install_stage_timeout_ms defaults to 900s.
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    env.service.sweep();
    assert_eq!(
        env.service.status("r1-a").state,
        OtaState::DeviceInstalling,
        "installing must use install_stage_timeout_ms (900s), not stage_timeout_ms (300s)"
    );
    env.service.on_device_left("r1-a");
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    env.service.sweep();
    assert_eq!(
        env.service.status("r1-a").state,
        OtaState::AwaitingReboot,
        "awaiting_reboot must also use install_stage_timeout_ms"
    );
    cleanup(&env);
}

#[tokio::test]
async fn gateway_failed_stage_carries_the_reason() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"apk-bytes-4");
    env.service
        .apply("r1-a", &artifact.artifact_id, Some(7))
        .unwrap();
    env.service.on_progress(
        "r1-a",
        "failed",
        None,
        Some("signature verification failed".into()),
        None,
    );
    let status = env.service.status("r1-a");
    assert_eq!(status.state, OtaState::Failed);
    assert_eq!(
        status.error.as_deref(),
        Some("signature verification failed")
    );
    cleanup(&env);
}

/// Android resume contract: a transient download failure keeps the artifact
/// usable, and a user-initiated re-apply (the console's 重试 button) re-sends
/// `ota_upgrade` with the SAME sha256 + version_code and a freshly issued
/// one-time URL — that is what lets the gateway's Range-resume sidecar
/// engage (it keys its .part by sha256, not by the per-dispatch URL).
#[tokio::test]
async fn retry_after_failed_stage_reapplies_the_same_artifact() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"retry-apk");
    env.service
        .apply("r1-a", &artifact.artifact_id, Some(12))
        .unwrap();
    env.service
        .on_progress("r1-a", "failed", None, Some("download_failed".into()), None);
    assert_eq!(env.service.status("r1-a").state, OtaState::Failed);

    // The retry is a plain re-apply of the same artifact (failed is terminal).
    let receipt = env
        .service
        .apply("r1-a", &artifact.artifact_id, Some(12))
        .expect("re-apply after failed must be accepted");
    assert_eq!(env.service.status("r1-a").state, OtaState::Pushing);
    assert!(receipt.url.contains("/ota/file/otadl"));

    // Both dispatches carry the same sha256 + version_code; only the token
    // (URL) differs.
    let log = crate::gateway::ota::test_support::ota_command_log(&env.hub);
    assert_eq!(log.len(), 2, "both dispatches must be audited: {log:?}");
    for entry in &log {
        assert_eq!(entry["sha256"], artifact.sha256);
        assert_eq!(entry["version_code"], 12);
    }
    assert_ne!(log[0]["url_host"], "", "host must be recorded");
    cleanup(&env);
}

#[tokio::test]
async fn apply_conflicts_while_in_flight_for_uncapable_and_offline_devices() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"apk-bytes-5");
    env.service
        .apply("r1-a", &artifact.artifact_id, Some(3))
        .unwrap();
    match env.service.apply("r1-a", &artifact.artifact_id, Some(3)) {
        Err(OtaApplyError::Conflict(_)) => {}
        other => panic!("expected Conflict for in-flight, got {other:?}"),
    }
    // A Linux-shaped sibling device without the capability.
    insert_device(&env.hub, "dot2-d", &["play_stream"], true);
    match env.service.apply("dot2-d", &artifact.artifact_id, Some(3)) {
        Err(OtaApplyError::Conflict(msg)) => assert!(msg.contains("ota_self_install"), "{msg}"),
        other => panic!("expected Conflict for capability gap, got {other:?}"),
    }
    cleanup(&env);
}

// --- artifacts -----------------------------------------------------------------

/// Build a minimal but structurally honest APK fixture: ZIP local-file
/// headers (PK\x03\x04) carrying AndroidManifest.xml, plus a binary-AXML
/// string pool with the package name encoded UTF-16LE — exactly what the
/// byte-scan is allowed to rely on.
fn apk_fixture(package: &str, filler: usize) -> Vec<u8> {
    let mut apk = Vec::new();
    apk.extend_from_slice(b"PK\x03\x04");
    apk.extend_from_slice(&[0u8; 22]); // local header remainder
    apk.extend_from_slice(b"AndroidManifest.xml");
    apk.extend_from_slice(&[0x03, 0x00, 0x08, 0x00]); // AXML string-pool header
    for u in package.encode_utf16() {
        apk.extend_from_slice(&u.to_le_bytes());
    }
    apk.extend(vec![0xABu8; filler]);
    apk
}

#[test]
fn artifact_validation_accepts_a_zip_with_the_package_string_in_axml() {
    let dir = std::env::temp_dir().join(format!("hm-ota-good-{}", crate::id::next("d")));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("good.apk");
    std::fs::write(&path, apk_fixture("homes.mymate.gateway", 5000)).unwrap();
    validate_apk_file(&path, OTA_MAX_ARTIFACT_BYTES).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn artifact_validation_rejects_wrong_package_not_a_zip_and_oversize() {
    let dir = std::env::temp_dir().join(format!("hm-ota-bad-{}", crate::id::next("d")));
    std::fs::create_dir_all(&dir).unwrap();
    // Wrong package: structurally a zip, but another app's manifest.
    let wrong = dir.join("wrong.apk");
    std::fs::write(&wrong, apk_fixture("com.someone.else", 10)).unwrap();
    let err = validate_apk_file(&wrong, OTA_MAX_ARTIFACT_BYTES).unwrap_err();
    assert!(err.contains("package string not found"), "{err}");
    // Not a zip.
    let notzip = dir.join("notzip.apk");
    std::fs::write(&notzip, b"MZ definitely not a zip payload").unwrap();
    let err = validate_apk_file(&notzip, OTA_MAX_ARTIFACT_BYTES).unwrap_err();
    assert!(err.contains("bad magic"), "{err}");
    // Oversize.
    let big = dir.join("big.apk");
    std::fs::write(&big, apk_fixture("homes.mymate.gateway", 2048)).unwrap();
    let err = validate_apk_file(&big, 1024).unwrap_err();
    assert!(err.contains("byte limit"), "{err}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn artifact_validation_finds_a_needle_straddling_the_read_boundary() {
    let dir = std::env::temp_dir().join(format!("hm-ota-bound-{}", crate::id::next("d")));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bound.apk");
    // ZIP magic + manifest up front; the PACKAGE needle sits at the very end
    // so its bytes arrive spread across two internal reads (the carry buffer
    // must glue them).
    let mut apk = Vec::new();
    apk.extend_from_slice(b"PK\x03\x04");
    apk.extend_from_slice(&[0u8; 22]);
    apk.extend_from_slice(b"AndroidManifest.xml");
    apk.extend(vec![0xEEu8; 128 * 1024 + 3]);
    for u in "homes.mymate.gateway".encode_utf16() {
        apk.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(&path, apk).unwrap();
    validate_apk_file(&path, OTA_MAX_ARTIFACT_BYTES).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn ingest_upload_registers_content_addressed_artifact() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let staged = env.data_dir.join("up.tmp");
    std::fs::write(&staged, apk_fixture("homes.mymate.gateway", 64)).unwrap();
    let (sha, size) = hash_file_streaming(&staged, OTA_MAX_ARTIFACT_BYTES).unwrap();
    let artifact = env
        .service
        .ingest_upload(&staged, size, sha.clone(), None)
        .unwrap();
    assert_eq!(artifact.artifact_id, sha);
    assert_eq!(artifact.version_code, None);
    assert!(env.service.cache_apk_path(&sha).exists());
    assert_eq!(env.service.artifacts().len(), 1);
    // Same content dedupes onto the same content-addressed id.
    let staged2 = env.data_dir.join("up2.tmp");
    std::fs::write(&staged2, apk_fixture("homes.mymate.gateway", 64)).unwrap();
    let (sha2, size2) = hash_file_streaming(&staged2, OTA_MAX_ARTIFACT_BYTES).unwrap();
    env.service
        .ingest_upload(&staged2, size2, sha2, None)
        .unwrap();
    assert_eq!(env.service.artifacts().len(), 1);
    cleanup(&env);
}

// --- cache LRU -----------------------------------------------------------------

#[tokio::test]
async fn cache_lru_evicts_oldest_beyond_the_cap() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    env.service.set_cache_cap_bytes(4096);
    for i in 0..3u8 {
        let content = apk_fixture("homes.mymate.gateway", 2048 + i as usize);
        put_artifact(&env, &content);
        // Distinct mtimes: the filesystem clock is coarse, so space them out.
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    env.service.enforce_cache_cap();
    assert!(
        env.service.artifacts().len() < 3,
        "LRU must evict; got {}",
        env.service.artifacts().len()
    );
    cleanup(&env);
}

// --- one-time tokens ------------------------------------------------------------

#[tokio::test]
async fn token_allows_bounded_retries_and_purges_on_terminal_states() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"token-apk");
    let receipt = env
        .service
        .apply("r1-a", &artifact.artifact_id, Some(5))
        .unwrap();
    for attempt in 0..DOWNLOAD_TOKEN_MAX_USES {
        assert!(
            env.service.consume_token(&receipt.token, None).is_ok(),
            "attempt {} must succeed",
            attempt + 1
        );
    }
    assert!(
        env.service.consume_token(&receipt.token, None).is_err(),
        "5th consume_token must fail after 4 bounded uses"
    );
    assert_eq!(env.service.outstanding_tokens("r1-a"), 0);

    // Move first OTA to terminal Failed so we can apply r2, then verify
    // terminal on_progress("installing") purges outstanding tokens.
    env.service
        .on_progress("r1-a", "failed", None, Some("reset".into()), Some(5));
    let r2 = env
        .service
        .apply("r1-a", &artifact.artifact_id, Some(5))
        .unwrap();
    assert_eq!(env.service.outstanding_tokens("r1-a"), 1);
    env.service
        .on_progress("r1-a", "installing", Some(95), None, Some(5));
    assert_eq!(env.service.outstanding_tokens("r1-a"), 0);
    assert!(env.service.consume_token(&r2.token, None).is_err());

    // Terminal on_device_joined_with_version_code (Done) purges any tokens too.
    env.service
        .on_device_joined_with_version_code("r1-a", Some(5));
    assert_eq!(env.service.status("r1-a").state, OtaState::Done);

    // Terminal on_progress("failed") purges outstanding tokens.
    let r3 = env
        .service
        .apply("r1-a", &artifact.artifact_id, Some(6))
        .unwrap();
    assert_eq!(env.service.outstanding_tokens("r1-a"), 1);
    env.service
        .on_progress("r1-a", "failed", None, Some("err".into()), Some(6));
    assert_eq!(env.service.outstanding_tokens("r1-a"), 0);
    assert!(env.service.consume_token(&r3.token, None).is_err());

    // Terminal on_device_joined_with_version_code (Failed on version mismatch
    // after installing) purges any remaining tokens.
    let r4 = env
        .service
        .apply("r1-a", &artifact.artifact_id, Some(7))
        .unwrap();
    assert_eq!(env.service.outstanding_tokens("r1-a"), 1);
    env.service.on_device_left("r1-a");
    {
        // Advance state past Pushing -> DeviceInstalling without on_progress
        // so token remains until on_device_joined_with_version_code fails it.
        let mut inner = lock(&env.service.inner);
        if let Some(ota) = inner.devices.get_mut("r1-a") {
            ota.state = OtaState::AwaitingReboot;
        }
    }
    env.service
        .on_device_joined_with_version_code("r1-a", Some(6));
    assert_eq!(env.service.status("r1-a").state, OtaState::Failed);
    assert_eq!(env.service.outstanding_tokens("r1-a"), 0);
    assert!(env.service.consume_token(&r4.token, None).is_err());

    cleanup(&env);
}

/// The token is bound to the issuing device AND the peer IP that device's
/// gateway connection dialed from (contract v0.36; the test env attaches
/// 127.0.0.1). A fetch surfacing from another host is refused without
/// consuming the token; a fetch from the recorded peer is accepted.
#[tokio::test]
async fn token_binding_refuses_a_foreign_peer_ip() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"bound-apk");
    let receipt = env
        .service
        .apply("r1-a", &artifact.artifact_id, Some(5))
        .unwrap();
    let err = env
        .service
        .consume_token(&receipt.token, Some("198.51.100.9".parse().unwrap()))
        .unwrap_err();
    assert!(
        err.contains("bound to device 'r1-a'") && err.contains("127.0.0.1"),
        "{err}"
    );
    // The refused attempt must NOT consume the token.
    assert!(env
        .service
        .consume_token(&receipt.token, Some("127.0.0.1".parse().unwrap()))
        .is_ok());
    cleanup(&env);
}

/// Without ConnectInfo the HTTP layer cannot see the requester's IP; the
/// binding then degrades to device+sha only (in-process test servers) while
/// still enforcing the 4-use bound.
#[tokio::test]
async fn token_without_peer_info_still_bounded() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"nopeer-apk");
    let receipt = env
        .service
        .apply("r1-a", &artifact.artifact_id, Some(5))
        .unwrap();
    for _ in 0..DOWNLOAD_TOKEN_MAX_USES {
        assert!(env.service.consume_token(&receipt.token, None).is_ok());
    }
    assert!(env.service.consume_token(&receipt.token, None).is_err());
    cleanup(&env);
}

#[tokio::test]
async fn token_ttl_expires_without_use() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    env.service.set_token_ttl_ms(60);
    let artifact = put_artifact(&env, b"ttl-apk");
    let receipt = env
        .service
        .apply("r1-a", &artifact.artifact_id, Some(5))
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let err = env.service.consume_token(&receipt.token, None).unwrap_err();
    assert!(err.contains("unknown or expired"), "{err}");
    cleanup(&env);
}

// --- streaming sha256 verification ---------------------------------------------

/// One-shot localhost HTTP responder (network in tests is localhost only).
async fn serve_once(payload: Vec<u8>, content_type: &str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let content_type = content_type.to_string();
    tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let mut sock = sock;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut buf = [0u8; 2048];
        let _ = sock.read(&mut buf).await;
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let _ = sock.write_all(head.as_bytes()).await;
        let _ = sock.write_all(&payload).await;
    });
    format!("http://{addr}/fixture")
}

#[tokio::test]
async fn fetch_channel_fails_when_the_download_hash_differs_from_version_json() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let payload = b"actual apk bytes".to_vec();
    let apk_url = serve_once(payload.clone(), "application/octet-stream").await;
    // version.json claims the hash of DIFFERENT bytes than are served.
    let claimed = Sha256::digest(b"different bytes than served");
    let manifest = ChannelManifest {
        version: "1.2.3".into(),
        version_code: 11,
        url: apk_url,
        sha256: format!("{claimed:x}"),
        size: payload.len() as u64,
    };
    let channel_url = serve_once(serde_json::to_vec(&manifest).unwrap(), "application/json").await;
    let err = env
        .service
        .fetch_channel(Some(&channel_url))
        .await
        .unwrap_err();
    assert!(err.contains("sha256 mismatch"), "{err}");
    // No artifact registered, no half-written cache file left behind.
    assert!(env.service.artifacts().is_empty());
    let cache_dir = env.data_dir.join(OTA_CACHE_DIR);
    let leftovers: Vec<_> = std::fs::read_dir(&cache_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| {
            e.path()
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s == "apk")
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "failed fetch must not leave an apk in the cache: {leftovers:?}"
    );
    cleanup(&env);
}

#[tokio::test]
async fn fetch_channel_stores_a_matching_artifact_with_version_code() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let payload = apk_fixture("homes.mymate.gateway", 512);
    let apk_url = serve_once(payload.clone(), "application/octet-stream").await;
    let claimed = Sha256::digest(&payload);
    let manifest = ChannelManifest {
        version: "2.0.0".into(),
        version_code: 21,
        url: apk_url,
        sha256: format!("{claimed:x}"),
        size: payload.len() as u64,
    };
    let channel_url = serve_once(serde_json::to_vec(&manifest).unwrap(), "application/json").await;
    let artifact = env.service.fetch_channel(Some(&channel_url)).await.unwrap();
    assert_eq!(artifact.sha256, format!("{claimed:x}"));
    assert_eq!(artifact.version_code, Some(21));
    assert_eq!(artifact.source, "channel");
    // The channel URL round-trips through the store.
    assert!(env.service.channel_url().is_none());
    env.service.set_channel_url(Some(&channel_url)).unwrap();
    assert_eq!(
        env.service.channel_url().as_deref(),
        Some(channel_url.as_str())
    );
    cleanup(&env);
}

// --- capability gate, end to end -----------------------------------------------

#[tokio::test]
async fn apply_to_a_linux_shaped_device_is_refused() {
    let env = env_with("r1-a", &["play_stream"], true);
    let artifact = put_artifact(&env, b"never-apk");
    let err = env.service.apply("r1-a", &artifact.artifact_id, Some(3));
    assert!(matches!(err, Err(OtaApplyError::Conflict(_))));
    cleanup(&env);
}

#[tokio::test]
async fn build_download_url_uses_core_local_ip_never_gateway_peer_ip_and_brackets_ipv6() {
    // Household mode: gateway at 192.0.2.21 dials Core on 192.0.2.168:8932.
    let env = env_with("r1-lan", &[OTA_SELF_INSTALL_CAPABILITY], true);
    crate::gateway::ota::test_support::attach_single_device_gateway_with_addrs(
        &env.hub,
        2,
        "r1-lan",
        &[OTA_SELF_INSTALL_CAPABILITY],
        true,
        Some(std::net::SocketAddr::from(([192, 0, 2, 21], 54321))),
        Some(std::net::SocketAddr::from(([192, 0, 2, 168], 8932))),
    );
    let artifact = put_artifact(&env, b"household-apk");
    let receipt = env
        .service
        .apply("r1-lan", &artifact.artifact_id, Some(461))
        .expect("household apply must succeed");
    assert!(
        receipt.url.starts_with("http://192.0.2.168:"),
        "download URL must advertise Core's local_addr (192.0.2.168), not gateway peer_addr: {}",
        receipt.url
    );
    assert!(
        !receipt.url.contains("192.0.2.21"),
        "download URL must never point at gateway's own IP: {}",
        receipt.url
    );

    // IPv6 host brackets: Core at fd00::168 accepted gateway at fd00::21.
    crate::gateway::ota::test_support::attach_single_device_gateway_with_addrs(
        &env.hub,
        3,
        "r1-v6",
        &[OTA_SELF_INSTALL_CAPABILITY],
        true,
        Some(std::net::SocketAddr::new(
            "fd00::21".parse().unwrap(),
            54322,
        )),
        Some(std::net::SocketAddr::new(
            "fd00::168".parse().unwrap(),
            8932,
        )),
    );
    let receipt_v6 = env
        .service
        .apply("r1-v6", &artifact.artifact_id, Some(461))
        .expect("ipv6 apply must succeed");
    assert!(
        receipt_v6.url.starts_with("http://[fd00::168]:"),
        "IPv6 download URL must bracket host: {}",
        receipt_v6.url
    );
    cleanup(&env);
}

#[tokio::test]
async fn on_progress_ignores_late_frames_after_terminal_done_or_failed() {
    let env = env_with("r1-term", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"terminal-guard-apk");
    env.service
        .apply("r1-term", &artifact.artifact_id, Some(461))
        .unwrap();
    env.service.on_progress(
        "r1-term",
        "failed",
        None,
        Some("sha_mismatch".into()),
        Some(461),
    );
    assert_eq!(env.service.status("r1-term").state, OtaState::Failed);
    // Late downloading frame must NOT resurrect Failed back to DeviceDownloading.
    env.service
        .on_progress("r1-term", "downloading", Some(50), None, Some(461));
    assert_eq!(env.service.status("r1-term").state, OtaState::Failed);

    // Re-apply and complete to Done, then verify late failed frame cannot clobber Done.
    env.service
        .apply("r1-term", &artifact.artifact_id, Some(461))
        .unwrap();
    env.service
        .on_progress("r1-term", "installing", None, None, Some(461));
    env.service.on_device_left("r1-term");
    env.service
        .on_device_joined_with_version_code("r1-term", Some(461));
    assert_eq!(env.service.status("r1-term").state, OtaState::Done);
    env.service.on_progress(
        "r1-term",
        "failed",
        None,
        Some("install_timeout".into()),
        Some(461),
    );
    assert_eq!(env.service.status("r1-term").state, OtaState::Done);
    cleanup(&env);
}

#[tokio::test]
async fn fetch_channel_rejects_non_apk_payload_even_when_sha256_matches() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let payload = b"not a zip or apk payload at all".to_vec();
    let apk_url = serve_once(payload.clone(), "application/octet-stream").await;
    let claimed = Sha256::digest(&payload);
    let manifest = ChannelManifest {
        version: "2.6.1".into(),
        version_code: 461,
        url: apk_url,
        sha256: format!("{claimed:x}"),
        size: payload.len() as u64,
    };
    let channel_url = serve_once(serde_json::to_vec(&manifest).unwrap(), "application/json").await;
    let err = env
        .service
        .fetch_channel(Some(&channel_url))
        .await
        .unwrap_err();
    assert!(err.contains("invalid apk"), "unexpected err: {err}");
    assert!(env.service.artifacts().is_empty());
    cleanup(&env);
}

#[test]
fn validate_channel_url_blocks_non_http_and_link_local_metadata() {
    assert!(validate_channel_url("file:///etc/passwd").is_err());
    assert!(validate_channel_url("http://169.254.169.254/latest/meta-data/").is_err());
    assert!(validate_channel_url("http://[::ffff:169.254.169.254]/latest/meta-data/").is_err());
    assert!(validate_channel_url("http://metadata.google.internal/computeMetadata/v1/").is_err());
    assert!(validate_channel_url("http://0.0.0.0:8080/version.json").is_err());
    assert!(validate_channel_url("http://[fe80::1]/version.json").is_err());
    assert!(validate_channel_url("http://100.64.0.1/version.json").is_err());
    assert!(validate_channel_url("http://user:pass@example.com/version.json").is_err());
    // Production policy (allow_loopback = false) must block IPv4-mapped loopback too.
    assert!(validate_channel_url_with("http://[::ffff:127.0.0.1]/version.json", false).is_err());
    assert!(validate_channel_url_with("http://127.0.0.1/version.json", false).is_err());
    assert!(validate_channel_url("https://github.com/yes999zc/home-mate-gateway-android/releases/download/v2.6.1/version.json").is_ok());
}

#[tokio::test]
async fn set_channel_url_validates_before_persisting() {
    let env = env_with("r1-a", &[OTA_SELF_INSTALL_CAPABILITY], true);
    assert!(env
        .service
        .set_channel_url(Some("http://[::ffff:169.254.169.254]/version.json"))
        .is_err());
    assert!(env.service.channel_url().is_none());
    assert!(env
        .service
        .set_channel_url(Some("http://metadata.google.internal/version.json"))
        .is_err());
    assert!(env.service.channel_url().is_none());
    cleanup(&env);
}

async fn serve_redirect_once(location: &str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let location = location.to_string();
    tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });
    format!("http://{addr}/redirect")
}

#[tokio::test]
async fn ota_http_client_blocks_ssrf_redirects_and_excessive_hops() {
    // Redirect to metadata / IPv4-mapped metadata / CGNAT must be rejected.
    for target in [
        "http://169.254.169.254/latest/meta-data/",
        "http://[::ffff:169.254.169.254]/latest/meta-data/",
        "http://metadata.google.internal/computeMetadata/v1/",
        "http://100.64.0.1/secret",
    ] {
        let url = serve_redirect_once(target).await;
        let err = fetch_text_capped(&url, OTA_MAX_MANIFEST_BYTES)
            .await
            .unwrap_err();
        assert!(
            err.contains("channel fetch"),
            "redirect to {target} should fail fetch_text_capped, got {err}"
        );
    }

    // Production redirect policy (allow_loopback = false) blocks 302 to loopback
    // and IPv4-mapped loopback even when initial host was allowed.
    for target in [
        "http://127.0.0.1:9/admin",
        "http://[::ffff:127.0.0.1]:9/admin",
    ] {
        let url = serve_redirect_once(target).await;
        let client = build_ota_http_client_inner(std::time::Duration::from_secs(5), true, false)
            .expect("client");
        let err = client.get(&url).send().await.unwrap_err();
        assert!(
            err.is_redirect() || err.to_string().contains("invalid channel url"),
            "redirect to {target} must be rejected by redirect policy: {err}"
        );
    }

    // Redirect loop > 5 hops must be rejected.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for hop in 0..8 {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{addr}/hop/{hop}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        }
    });
    let err = fetch_text_capped(&format!("http://{addr}/start"), OTA_MAX_MANIFEST_BYTES)
        .await
        .unwrap_err();
    assert!(err.contains("channel fetch"), "excessive hops err: {err}");
}

#[tokio::test]
async fn token_and_download_url_canonicalize_ipv4_mapped_ipv6() {
    let env = env_with("r1-mapped", &[OTA_SELF_INSTALL_CAPABILITY], true);
    crate::gateway::ota::test_support::attach_single_device_gateway_with_addrs(
        &env.hub,
        4,
        "r1-mapped",
        &[OTA_SELF_INSTALL_CAPABILITY],
        true,
        Some("[::ffff:192.168.1.21]:54321".parse().unwrap()),
        Some("[::ffff:192.168.1.168]:8932".parse().unwrap()),
    );
    let artifact = put_artifact(&env, b"mapped-apk");
    let receipt = env
        .service
        .apply("r1-mapped", &artifact.artifact_id, Some(461))
        .expect("mapped apply must succeed");
    assert!(
        receipt.url.starts_with("http://192.168.1.168:"),
        "format_url_host must canonicalize ::ffff:192.168.1.168 to IPv4, got {}",
        receipt.url
    );
    // Both IPv4 and IPv4-mapped IPv6 peer addresses match after canonicalization.
    assert!(env
        .service
        .consume_token(&receipt.token, Some("192.168.1.21".parse().unwrap()))
        .is_ok());
    assert!(env
        .service
        .consume_token(&receipt.token, Some("::ffff:192.168.1.21".parse().unwrap()))
        .is_ok());
    // A different IP is still rejected without consuming the remaining uses.
    assert!(env
        .service
        .consume_token(&receipt.token, Some("192.168.1.99".parse().unwrap()))
        .is_err());
    cleanup(&env);
}

#[tokio::test]
async fn transient_reconnect_during_preparing_and_pushing_does_not_fail_ota() {
    let env = env_with("r1-prep", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"prep-push-apk");
    env.service
        .apply("r1-prep", &artifact.artifact_id, Some(456))
        .unwrap();
    assert_eq!(env.service.status("r1-prep").state, OtaState::Pushing);

    // Reconnect with old version_code while Pushing must NOT fail OTA.
    env.service
        .on_device_joined_with_version_code("r1-prep", Some(455));
    assert_eq!(env.service.status("r1-prep").state, OtaState::Pushing);

    // Same-version reconnect while Preparing must NOT falsely complete Done.
    {
        let mut inner = lock(&env.service.inner);
        if let Some(ota) = inner.devices.get_mut("r1-prep") {
            ota.state = OtaState::Preparing;
        }
    }
    env.service
        .on_device_joined_with_version_code("r1-prep", Some(456));
    assert_eq!(env.service.status("r1-prep").state, OtaState::Preparing);
    cleanup(&env);
}

#[tokio::test]
async fn ota_service_new_cleans_orphaned_staging_files() {
    let data_dir = std::env::temp_dir().join(format!(
        "hm-ota-staging-clean-{}-{}",
        std::process::id(),
        crate::id::now_ms()
    ));
    let cache_dir = data_dir.join(OTA_CACHE_DIR);
    std::fs::create_dir_all(&cache_dir).unwrap();
    let orphan1 = cache_dir.join(".staging-ota-orphan-1");
    let orphan2 = cache_dir.join(".staging-ota-orphan-2");
    let keep = cache_dir.join("keep-file.txt");
    std::fs::write(&orphan1, b"partial").unwrap();
    std::fs::write(&orphan2, b"partial2").unwrap();
    std::fs::write(&keep, b"keep").unwrap();

    let hub = DeviceHub::new();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let _service = OtaService::new(hub, store, &data_dir);

    assert!(!orphan1.exists(), "orphan staging file 1 must be removed");
    assert!(!orphan2.exists(), "orphan staging file 2 must be removed");
    assert!(keep.exists(), "non-staging cache files must remain intact");
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn sweep_timeout_purges_device_download_tokens() {
    let env = env_with("r1-sweep-tok", &[OTA_SELF_INSTALL_CAPABILITY], true);
    let artifact = put_artifact(&env, b"sweep-token-apk");
    let receipt = env
        .service
        .apply("r1-sweep-tok", &artifact.artifact_id, Some(462))
        .unwrap();
    assert_eq!(env.service.status("r1-sweep-tok").state, OtaState::Pushing);

    env.service.set_stage_timeout_ms(0);
    std::thread::sleep(std::time::Duration::from_millis(5));
    env.service.sweep();

    assert_eq!(env.service.status("r1-sweep-tok").state, OtaState::Failed);
    assert_eq!(env.service.outstanding_tokens("r1-sweep-tok"), 0);
    let err = env
        .service
        .consume_token(&receipt.token, None)
        .expect_err("timed-out sweep must purge download token");
    assert!(
        err.contains("unknown or expired token"),
        "expected unknown or expired token after token purge, got {err:?}"
    );
    cleanup(&env);
}

fn cleanup(env: &TestEnv) {
    let _ = std::fs::remove_dir_all(&env.data_dir);
}
