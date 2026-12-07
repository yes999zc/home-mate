//! Contract v0.36: the console-driven silent upgrade loop for Android
//! gateways that declare `ota_self_install`.
//!
//! Ownership: THIS module owns the per-device OTA state machine, the
//! content-addressed artifact cache, the one-time download tokens and the
//! online-channel client. The hub (`gateway`) only routes the `ota_upgrade`
//! command frame and attributes `ota_progress` facts; nothing here touches
//! connection or audio state. "done" is never reported by the gateway: after
//! the package replace restarts it, the core reads the reconnected hello's
//! `gateway_version_code` (additive optional) and derives completion by
//! comparing against the dispatched target.
//!
//! State machine: `idle → preparing(url issued) → pushing →
//! device_downloading → device_verifying → device_installing →
//! awaiting_reboot → done`, plus `failed{reason}` from any state. Any
//! non-terminal state silent for longer than its stage timeout fails with an
//! explicit reason: 5 minutes for progress-streaming/dispatch stages,
//! 15 minutes for `device_installing` / `awaiting_reboot` where `pm install`
//! runs silently (see [`DEVICE_INSTALL_STAGE_TIMEOUT_MS`]). A sweep timeout
//! during `device_installing` / `awaiting_reboot` sets `timed_out`, so a
//! late post-reboot hello readback of `version_code >= target` still
//! completes the record as `done`. State survives core restart in memory
//! only — a restart leaves devices `idle`.

use crate::gateway::{DeviceEvent, DeviceHub, OTA_SELF_INSTALL_CAPABILITY};
use crate::store::Store;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Artifact cache directory name under the core data dir.
pub const OTA_CACHE_DIR: &str = "ota-cache";
/// Hard upload/download size cap for one APK artifact.
pub const OTA_MAX_ARTIFACT_BYTES: u64 = 64 * 1024 * 1024;
/// Default LRU cap for the whole cache directory.
pub const DEFAULT_CACHE_CAP_BYTES: u64 = 256 * 1024 * 1024;
/// One-time download token lifetime.
pub const DOWNLOAD_TOKEN_TTL_MS: u64 = 10 * 60 * 1000;
/// Bounded download attempts allowed per issued token (handles transient Range
/// resume retries without permitting unbounded reuse).
pub const DOWNLOAD_TOKEN_MAX_USES: u8 = 4;
/// Production silence timeout for stages that stream progress facts
/// (`downloading`, `verifying`) and core-side dispatch stages (`preparing`,
/// `pushing`).
pub const DEVICE_STAGE_TIMEOUT_MS: u64 = 5 * 60 * 1000;
/// Production silence timeout for `device_installing` and `awaiting_reboot`.
/// Field-calibrated on R1 (4×A7, 24 MB APK under whole-house load took ~5 min
/// in `pm install`); 900 s gives 3× headroom while late completion recovers
/// any install that finishes even later.
pub const DEVICE_INSTALL_STAGE_TIMEOUT_MS: u64 = 15 * 60 * 1000;
/// The gateway APK package name the byte-scan must find in binary AXML.
pub const EXPECTED_PACKAGE: &str = "homes.mymate.gateway";

const CHANNEL_URL_CONFIG_KEY: &str = "ota.channel_url";

// --- state machine ------------------------------------------------------------

/// Per-device OTA lifecycle. Serialized snake_case for the management API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OtaState {
    Idle,
    /// One-time URL issued; the command frame is being prepared.
    Preparing,
    /// The `ota_upgrade` frame was handed to the gateway connection.
    Pushing,
    DeviceDownloading,
    DeviceVerifying,
    DeviceInstalling,
    /// The gateway dropped (package replace restarts it); waiting for the
    /// reconnect + version_code readback.
    AwaitingReboot,
    /// Derived by the core from the version_code readback after reconnect.
    Done,
    Failed,
}

impl OtaState {
    /// True while an OTA occupies the device (an apply must be refused).
    pub fn is_in_flight(self) -> bool {
        !matches!(self, Self::Idle | Self::Done | Self::Failed)
    }
}

/// The gateway stages on the wire (fixed contract): downloading | verifying |
/// installing | failed.
pub const OTA_STAGES: &[&str] = &["downloading", "verifying", "installing", "failed"];

#[derive(Debug, Clone)]
pub struct OtaStatus {
    pub state: OtaState,
    /// Raw gateway stage when one was reported ("downloading", …).
    pub stage: Option<String>,
    pub percent: Option<u8>,
    pub error: Option<String>,
    /// Last version_code the gateway reported (progress frame or readback).
    pub version_code: Option<u32>,
    /// Core wall clock (ms) of the last transition.
    pub updated_at: u64,
    pub target_sha256: Option<String>,
    pub target_version_code: Option<u32>,
}

#[derive(Debug, Clone)]
struct DeviceOta {
    state: OtaState,
    stage: Option<String>,
    percent: Option<u8>,
    error: Option<String>,
    version_code: Option<u32>,
    target_sha256: String,
    target_version_code: u32,
    updated_at: u64,
    updated_instant: std::time::Instant,
    /// True ONLY when `sweep()` closed a `DeviceInstalling` or
    /// `AwaitingReboot` record due to silence timeout. Allows a late
    /// post-reboot hello readback (`vc >= target`) to promote the record to
    /// `Done`. Real failures (gateway `failed` stage, readback mismatch) and
    /// pre-install timeouts never set this flag.
    timed_out: bool,
}

impl DeviceOta {
    fn status(&self) -> OtaStatus {
        OtaStatus {
            state: self.state,
            stage: self.stage.clone(),
            percent: self.percent,
            error: self.error.clone(),
            version_code: self.version_code,
            updated_at: self.updated_at,
            target_sha256: Some(self.target_sha256.clone()),
            target_version_code: Some(self.target_version_code),
        }
    }
}

// --- artifacts and cache ------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize)]
pub struct OtaArtifact {
    /// Content-addressed: the lowercase hex sha256 of the APK bytes.
    pub artifact_id: String,
    pub sha256: String,
    pub size: u64,
    /// Known for channel-fetched artifacts (version.json); unknown (null) for
    /// raw console uploads — the caller supplies one at apply time.
    pub version_code: Option<u32>,
    pub version: Option<String>,
    /// "upload" | "channel".
    pub source: String,
    pub added_ms: u64,
}

impl OtaArtifact {
    fn from_json(v: &serde_json::Value) -> Option<Self> {
        Some(Self {
            artifact_id: v.get("artifact_id")?.as_str()?.to_string(),
            sha256: v.get("sha256")?.as_str()?.to_string(),
            size: v.get("size")?.as_u64()?,
            version_code: v
                .get("version_code")
                .and_then(|x| x.as_u64())
                .map(|x| x as u32),
            version: v
                .get("version")
                .and_then(|x| x.as_str())
                .map(str::to_string),
            source: v
                .get("source")
                .and_then(|x| x.as_str())
                .unwrap_or("upload")
                .to_string(),
            added_ms: v.get("added_ms").and_then(|x| x.as_u64()).unwrap_or(0),
        })
    }
}

/// One version.json entry of an online channel (self-hosted mirror or a
/// static file attached to a release — same shape, no special GitHub mode).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChannelManifest {
    pub version: String,
    pub version_code: u32,
    pub url: String,
    /// 64-char lowercase hex.
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone)]
struct DownloadToken {
    device: String,
    sha256: String,
    expires_at: std::time::Instant,
    remaining_uses: u8,
    /// The peer IP the device's gateway connection dialed from at issue time
    /// (None when the hub had no connection info). The HTTP download
    /// enforces the binding when it can see the requester's IP.
    peer_ip: Option<std::net::IpAddr>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct TokenReceipt {
    pub token: String,
    pub device: String,
    pub url: String,
    pub expires_ms: u64,
}

/// Per-device hub facts, maintained EXCLUSIVELY by the event pump from
/// `DeviceEvent`s (DeviceJoined carries the Hello descriptor). The status and
/// apply paths read this cache INSTEAD of querying hub state: status polls
/// then never touch `hub.state` at all, which structurally removes them from
/// any hub-internal lock cycle (R1 field blocker #2, serial-136).
#[derive(Debug, Clone, Copy)]
struct DeviceKnown {
    capable: bool,
    connected: bool,
}

struct OtaInner {
    devices: HashMap<String, DeviceOta>,
    artifacts: HashMap<String, OtaArtifact>,
    tokens: HashMap<String, DownloadToken>,
    known: HashMap<String, DeviceKnown>,
    cache_cap_bytes: u64,
    stage_timeout_ms: u64,
    install_stage_timeout_ms: u64,
    token_ttl_ms: u64,
}

/// Errors of [`OtaService::apply`], mapped to HTTP outcomes by the API layer.
#[derive(Debug, Clone)]
pub enum OtaApplyError {
    /// 409: not capable, offline, or an OTA is already in flight.
    Conflict(String),
    /// 400/404: unknown artifact, artifact file missing, no version_code.
    BadRequest(String),
}

pub struct OtaService {
    inner: Mutex<OtaInner>,
    hub: Arc<DeviceHub>,
    store: Arc<Store>,
    cache_dir: PathBuf,
    /// Dedicated progress channel (contract v0.36, R1 blocker #2): progress
    /// events arrive HERE, not on the shared control broadcast, so the hub
    /// reader never emits them while holding hub.state.
    progress_rx: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<DeviceEvent>>>,
}

impl OtaService {
    /// Build the service, reload the artifact registry from the cache dir,
    /// subscribe to hub control events and start the silence sweep.
    /// Requires a tokio runtime (the AppState constructor runs in one).
    pub fn new(hub: Arc<DeviceHub>, store: Arc<Store>, data_dir: &Path) -> Arc<Self> {
        let cache_dir = data_dir.join(OTA_CACHE_DIR);
        let _ = std::fs::create_dir_all(&cache_dir);
        let mut artifacts = HashMap::new();
        if let Ok(entries) = std::fs::read_dir(&cache_dir) {
            for e in entries.flatten() {
                let path = e.path();
                if path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|name| name.starts_with(".staging-"))
                {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                if let Ok(raw) = std::fs::read_to_string(&path) {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                        if let Some(a) = OtaArtifact::from_json(&v) {
                            if cache_apk_path(&cache_dir, &a.sha256).exists() {
                                artifacts.insert(a.artifact_id.clone(), a);
                            }
                        }
                    }
                }
            }
        }
        let (progress_tx, progress_rx) = tokio::sync::mpsc::unbounded_channel();
        hub.set_ota_progress_sink(progress_tx);
        let service = Arc::new(Self {
            progress_rx: Mutex::new(Some(progress_rx)),
            inner: Mutex::new(OtaInner {
                devices: HashMap::new(),
                artifacts,
                tokens: HashMap::new(),
                known: HashMap::new(),
                cache_cap_bytes: DEFAULT_CACHE_CAP_BYTES,
                stage_timeout_ms: DEVICE_STAGE_TIMEOUT_MS,
                install_stage_timeout_ms: DEVICE_INSTALL_STAGE_TIMEOUT_MS,
                token_ttl_ms: DOWNLOAD_TOKEN_TTL_MS,
            }),
            hub,
            store,
            cache_dir,
        });
        // Background pumps need a runtime; AppState construction can run
        // outside one in some tests (same guard as the shared-memory sync).
        if tokio::runtime::Handle::try_current().is_ok() {
            service.spawn_event_pump();
            service.spawn_sweep();
        }
        service
    }

    /// Test hook: shrink the silence timeout (milliseconds).
    pub fn set_stage_timeout_ms(&self, ms: u64) {
        lock(&self.inner).stage_timeout_ms = ms;
    }

    /// Test hook: shrink the install/awaiting-reboot silence timeout (milliseconds).
    pub fn set_install_stage_timeout_ms(&self, ms: u64) {
        lock(&self.inner).install_stage_timeout_ms = ms;
    }

    /// Test hook: shrink the download-token TTL (milliseconds).
    pub fn set_token_ttl_ms(&self, ms: u64) {
        lock(&self.inner).token_ttl_ms = ms;
    }

    pub fn set_cache_cap_bytes(&self, bytes: u64) {
        lock(&self.inner).cache_cap_bytes = bytes;
    }

    fn spawn_event_pump(self: &Arc<Self>) {
        let mut rx = self.hub.subscribe_control();
        let service = self.clone();
        tokio::spawn(async move {
            let mut progress_rx = lock(&service.progress_rx).take();
            loop {
                let ev = if let Some(prx) = progress_rx.as_mut() {
                    // Progress rides the dedicated channel (never the shared
                    // broadcast — R1 blocker #2). Other events ride control.
                    tokio::select! {
                        ev = prx.recv() => match ev {
                            Some(ev) => ev,
                            None => {
                                progress_rx = None;
                                continue;
                            }
                        },
                        ev = rx.recv() => match ev {
                            Ok(ev) => ev,
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                                tracing::warn!(n, "ota service lagged on control events");
                                continue;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                        },
                    }
                } else {
                    match rx.recv().await {
                        Ok(ev) => ev,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            tracing::warn!(n, "ota service lagged on control events");
                            continue;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                    }
                };
                match ev {
                    DeviceEvent::OtaProgress {
                        device,
                        stage,
                        percent,
                        error,
                        version_code,
                    } => service.on_progress(&device, &stage, percent, error, version_code),
                    DeviceEvent::DeviceLeft { device } => {
                        service.on_device_left(&device);
                        service.on_device_known_left(&device);
                    }
                    DeviceEvent::DeviceJoined {
                        device,
                        gateway_version_code,
                        ..
                    } => {
                        service.on_device_known_joined(
                            &device.stable_id,
                            device
                                .capabilities
                                .iter()
                                .any(|c| c == OTA_SELF_INSTALL_CAPABILITY),
                        );
                        service.on_device_joined_with_version_code(
                            &device.stable_id,
                            gateway_version_code,
                        );
                    }
                    _ => {}
                }
            }
        });
    }

    fn spawn_sweep(self: &Arc<Self>) {
        let service = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(10));
            loop {
                tick.tick().await;
                service.sweep();
            }
        });
    }

    /// Fail every non-terminal state that has been silent past its stage
    /// timeout. `DeviceInstalling` / `AwaitingReboot` use the calibrated wide
    /// window (`install_stage_timeout_ms`) and set `timed_out = true` when
    /// swept, allowing a late post-reboot hello readback (`vc >= target`) to
    /// complete the record as `Done`. Pre-install timeouts never set
    /// `timed_out` so a same-version reconnect cannot falsely complete.
    pub fn sweep(&self) {
        let now = crate::id::now_ms();
        let now_instant = std::time::Instant::now();
        let mut inner = lock(&self.inner);
        let stage_timeout = inner.stage_timeout_ms;
        let install_timeout = inner.install_stage_timeout_ms;
        let mut timed_out_devices = Vec::new();
        for (device, ota) in inner.devices.iter_mut() {
            if !ota.state.is_in_flight() {
                continue;
            }
            let in_install_phase = matches!(
                ota.state,
                OtaState::DeviceInstalling | OtaState::AwaitingReboot
            );
            let timeout = if in_install_phase {
                install_timeout
            } else {
                stage_timeout
            };
            if now_instant.saturating_duration_since(ota.updated_instant)
                > std::time::Duration::from_millis(timeout)
            {
                tracing::warn!(device, state = ?ota.state, "ota timeout");
                ota.state = OtaState::Failed;
                ota.timed_out = in_install_phase;
                ota.error = Some(format!(
                    "timeout: no progress for {}s in {}",
                    timeout / 1000,
                    ota.stage.as_deref().unwrap_or("idle")
                ));
                ota.updated_at = now;
                ota.updated_instant = now_instant;
                timed_out_devices.push(device.clone());
            }
        }
        for device in timed_out_devices {
            inner.tokens.retain(|_, t| t.device != device);
        }
    }

    // -- progress intake ----------------------------------------------------

    pub fn on_progress(
        &self,
        device: &str,
        stage: &str,
        percent: Option<u8>,
        error: Option<String>,
        version_code: Option<u32>,
    ) {
        let now = crate::id::now_ms();
        let now_instant = std::time::Instant::now();
        let mut inner = lock(&self.inner);
        let Some(ota) = inner.devices.get_mut(device) else {
            // Progress for a device we never dispatched to: record-only.
            return;
        };
        if !ota.state.is_in_flight() {
            // Guard terminal states (Done / Failed / Idle) against late or
            // reordered progress frames arriving after completion/failure.
            return;
        }
        ota.percent = percent;
        ota.version_code = version_code.or(ota.version_code);
        ota.updated_at = now;
        ota.updated_instant = now_instant;
        let mut purge_tokens = false;
        match stage {
            "downloading" => {
                ota.state = OtaState::DeviceDownloading;
                ota.stage = Some(stage.to_string());
                ota.error = None;
            }
            "verifying" => {
                ota.state = OtaState::DeviceVerifying;
                ota.stage = Some(stage.to_string());
                ota.error = None;
            }
            "installing" => {
                ota.state = OtaState::DeviceInstalling;
                ota.stage = Some(stage.to_string());
                ota.error = None;
                purge_tokens = true;
            }
            "failed" => {
                ota.state = OtaState::Failed;
                ota.timed_out = false;
                ota.error = Some(error.unwrap_or_else(|| "gateway reported failure".into()));
                purge_tokens = true;
            }
            other => {
                // The stage set is fixed by contract; an unknown stage must
                // not fail the OTA — refresh freshness, keep the state.
                ota.stage = Some(other.to_string());
            }
        }
        if purge_tokens {
            inner.tokens.retain(|_, t| t.device != device);
        }
        // DELIBERATELY no `done` derivation here: the real producer echoes
        // the COMMAND's target version_code on every progress frame (first
        // `downloading` included), so a frame carrying `version_code >=
        // target` says nothing about an installed package. `Done` is derived
        // EXCLUSIVELY in `on_device_joined` from the post-reboot
        // `gateway_version_code` hello readback — the version_code stored
        // above is display-only.
    }

    pub fn on_device_left(&self, device: &str) {
        let now = crate::id::now_ms();
        let now_instant = std::time::Instant::now();
        let mut inner = lock(&self.inner);
        let Some(ota) = inner.devices.get_mut(device) else {
            return;
        };
        if ota.state == OtaState::DeviceInstalling {
            // The gateway dropped while installing: package replace restarts
            // the process — this IS the expected reboot.
            ota.state = OtaState::AwaitingReboot;
            ota.updated_at = now;
            ota.updated_instant = now_instant;
        }
    }

    pub fn on_device_joined(&self, device: &str) {
        let vc = self.hub.device_gateway_version_code(device);
        self.on_device_joined_with_version_code(device, vc);
    }

    pub fn on_device_joined_with_version_code(&self, device: &str, version_code: Option<u32>) {
        let now = crate::id::now_ms();
        let now_instant = std::time::Instant::now();
        let mut inner = lock(&self.inner);
        let (state, target, sweep_timed_out) = match inner.devices.get(device) {
            Some(o) if o.state.is_in_flight() => (o.state, o.target_version_code, false),
            // Late completion: an install/awaiting-reboot record closed
            // solely by the silence sweep can still be promoted to Done
            // when the post-reboot hello readback proves `vc >= target`.
            Some(o) if o.state == OtaState::Failed && o.timed_out => {
                (o.state, o.target_version_code, true)
            }
            _ => return,
        };
        // During prepare/push/download/verify the gateway's background OTA
        // thread has not started `pm install` yet. A transient northbound TCP
        // reconnect here must neither fail the upgrade (old version_code < target)
        // nor falsely complete a same-version reinstall (version_code == target).
        if !sweep_timed_out
            && matches!(
                state,
                OtaState::Preparing
                    | OtaState::Pushing
                    | OtaState::DeviceDownloading
                    | OtaState::DeviceVerifying
            )
        {
            tracing::info!(
                device,
                ?state,
                version_code,
                target,
                "ignoring transient reconnect while gateway is preparing/pushing/downloading/verifying"
            );
            return;
        }
        let Some(vc) = version_code else {
            if sweep_timed_out {
                return;
            }
            // Older gateway without the readback: keep waiting; the
            // silence timeout closes the loop with an explicit reason.
            tracing::info!(
                device,
                ?state,
                "ota reconnect without version_code readback"
            );
            return;
        };
        let mut reached_terminal = false;
        if let Some(ota) = inner.devices.get_mut(device) {
            ota.version_code = Some(vc);
            ota.updated_at = now;
            ota.updated_instant = now_instant;
            if vc >= target {
                ota.state = OtaState::Done;
                ota.stage = None;
                ota.percent = None;
                ota.error = None;
                ota.timed_out = false;
                reached_terminal = true;
                tracing::info!(
                    device,
                    vc,
                    target,
                    sweep_timed_out,
                    "ota done (hello readback >= target)"
                );
            } else if sweep_timed_out {
                // Late readback confirms the package was never replaced.
                reached_terminal = true;
                tracing::info!(
                    device,
                    vc,
                    target,
                    "late ota readback below target; stays failed"
                );
            } else {
                ota.state = OtaState::Failed;
                ota.timed_out = false;
                ota.error = Some(format!(
                    "reconnected with version_code {vc}, expected >= {target}"
                ));
                reached_terminal = true;
            }
        }
        if reached_terminal {
            inner.tokens.retain(|_, t| t.device != device);
        }
    }

    // -- status -------------------------------------------------------------

    /// Event-pump maintenance of the hub-facts cache (I-only; the pump never
    /// touches `hub.state`).
    pub fn on_device_known_joined(&self, device: &str, capable: bool) {
        let mut inner = lock(&self.inner);
        inner.known.insert(
            device.to_string(),
            DeviceKnown {
                capable,
                connected: true,
            },
        );
    }

    pub fn on_device_known_left(&self, device: &str) {
        let mut inner = lock(&self.inner);
        if let Some(known) = inner.known.get_mut(device) {
            known.connected = false;
        }
    }

    /// Hub-facts snapshot from the event cache (NO hub.state access).
    pub fn device_known(&self, device: &str) -> (bool, bool) {
        let inner = lock(&self.inner);
        match inner.known.get(device) {
            Some(k) => (k.capable, k.connected),
            None => (false, false),
        }
    }

    pub fn status(&self, device: &str) -> OtaStatus {
        let inner = lock(&self.inner);
        inner
            .devices
            .get(device)
            .map(DeviceOta::status)
            .unwrap_or(OtaStatus {
                state: OtaState::Idle,
                stage: None,
                percent: None,
                error: None,
                version_code: None,
                updated_at: crate::id::now_ms(),
                target_sha256: None,
                target_version_code: None,
            })
    }

    // -- artifacts ----------------------------------------------------------

    pub fn artifacts(&self) -> Vec<OtaArtifact> {
        let inner = lock(&self.inner);
        let mut list: Vec<OtaArtifact> = inner.artifacts.values().cloned().collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.added_ms));
        list
    }

    pub fn artifact(&self, artifact_id: &str) -> Option<OtaArtifact> {
        lock(&self.inner).artifacts.get(artifact_id).cloned()
    }

    pub fn cache_apk_path(&self, sha256: &str) -> PathBuf {
        cache_apk_path(&self.cache_dir, sha256)
    }

    /// Register an already-staged, already-hashed upload: verify the APK
    /// structure (ZIP with AndroidManifest.xml and the expected package
    /// string in binary AXML), move the temp file into the content-addressed
    /// cache and record the artifact.
    pub fn ingest_upload(
        &self,
        staged: &Path,
        size: u64,
        sha256: String,
        version: Option<String>,
    ) -> Result<OtaArtifact, String> {
        validate_apk_file(staged, OTA_MAX_ARTIFACT_BYTES)?;
        let dest = self.cache_apk_path(&sha256);
        // Same-content artifacts dedupe by construction; replace atomically.
        if dest.exists() {
            let _ = std::fs::remove_file(&dest);
        }
        std::fs::rename(staged, &dest).map_err(|e| format!("cache write: {e}"))?;
        let artifact = OtaArtifact {
            artifact_id: sha256.clone(),
            sha256,
            size,
            version_code: None,
            version,
            source: "upload".into(),
            added_ms: crate::id::now_ms(),
        };
        self.register_artifact(&artifact);
        self.enforce_cache_cap();
        Ok(artifact)
    }

    /// Register a channel-fetched artifact (the file is already in place).
    fn register_artifact(&self, artifact: &OtaArtifact) {
        let meta = self
            .cache_dir
            .join(format!("{}.meta.json", artifact.sha256));
        let value = json!({
            "artifact_id": artifact.artifact_id,
            "sha256": artifact.sha256,
            "size": artifact.size,
            "version_code": artifact.version_code,
            "version": artifact.version,
            "source": artifact.source,
            "added_ms": artifact.added_ms,
        });
        if let Ok(raw) = serde_json::to_string_pretty(&value) {
            let _ = std::fs::write(meta, raw);
        }
        lock(&self.inner)
            .artifacts
            .insert(artifact.artifact_id.clone(), artifact.clone());
    }

    /// LRU cap: delete oldest-mtime artifacts (file + sidecar) until the
    /// directory fits the budget. Content-addressed names make deletion safe
    /// while an artifact is being downloaded only in the pathological
    /// over-cap case; the 256 MiB default makes that unreachable in practice.
    pub fn enforce_cache_cap(&self) {
        let cap = lock(&self.inner).cache_cap_bytes;
        let Ok(entries) = std::fs::read_dir(&self.cache_dir) else {
            return;
        };
        let mut apks: Vec<(std::time::SystemTime, PathBuf, u64, String)> = Vec::new();
        let mut total = 0u64;
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|s| s.to_str()) != Some("apk") {
                continue;
            }
            let meta = match e.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            let size = meta.len();
            total += size;
            let mtime = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_string();
            apks.push((mtime, path.clone(), size, stem));
        }
        if total <= cap {
            return;
        }
        apks.sort_by_key(|(t, _, _, _)| *t);
        for (_, path, size, stem) in apks {
            if total <= cap {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(size);
                let _ = std::fs::remove_file(self.cache_dir.join(format!("{stem}.meta.json")));
                lock(&self.inner).artifacts.remove(&stem);
                tracing::info!(stem, total, "ota cache lru evicted");
            }
        }
    }

    // -- channel ------------------------------------------------------------

    pub fn channel_url(&self) -> Option<String> {
        self.store
            .config_get(CHANNEL_URL_CONFIG_KEY)
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
    }

    pub fn set_channel_url(&self, url: Option<&str>) -> Result<(), String> {
        match url.map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => {
                validate_channel_url(u)?;
                self.store
                    .config_set(CHANNEL_URL_CONFIG_KEY, u)
                    .map_err(|e| format!("store: {e}"))
            }
            None => self
                .store
                .config_delete(CHANNEL_URL_CONFIG_KEY)
                .map_err(|e| format!("store: {e}")),
        }
    }

    /// Fetch and validate version.json from the channel. No APK download.
    pub async fn check_channel(
        &self,
        channel_url: Option<&str>,
    ) -> Result<ChannelManifest, String> {
        let url = channel_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.channel_url())
            .ok_or_else(|| "no channel_url configured".to_string())?;
        validate_channel_url(&url)?;
        let raw = fetch_text_capped(&url, OTA_MAX_MANIFEST_BYTES).await?;
        let manifest: ChannelManifest =
            serde_json::from_str(raw.trim()).map_err(|e| format!("version.json parse: {e}"))?;
        validate_manifest(&manifest)?;
        validate_channel_url(&manifest.url)?;
        Ok(manifest)
    }

    /// Download the channel APK, stream SHA-256, verify against version.json,
    /// validate APK structure, and store in the cache. `channel_url` None = the configured channel.
    pub async fn fetch_channel(
        self: &Arc<Self>,
        channel_url: Option<&str>,
    ) -> Result<OtaArtifact, String> {
        let manifest = self.check_channel(channel_url).await?;
        let staged = self
            .cache_dir
            .join(format!(".staging-{}", crate::id::next("ota")));
        let (size, actual_sha) =
            download_and_hash(&manifest.url, &staged, OTA_MAX_ARTIFACT_BYTES).await?;
        if actual_sha != manifest.sha256 {
            let _ = tokio::fs::remove_file(&staged).await;
            return Err(format!(
                "sha256 mismatch: version.json says {}, download hashed {}",
                manifest.sha256, actual_sha
            ));
        }
        if size != manifest.size {
            let _ = tokio::fs::remove_file(&staged).await;
            return Err(format!(
                "size mismatch: version.json says {}, downloaded {}",
                manifest.size, size
            ));
        }
        let staged_for_validate = staged.clone();
        let valid = tokio::task::spawn_blocking(move || {
            validate_apk_file(&staged_for_validate, OTA_MAX_ARTIFACT_BYTES)
        })
        .await
        .map_err(|e| format!("apk validate join: {e}"))?;
        if let Err(e) = valid {
            let _ = tokio::fs::remove_file(&staged).await;
            return Err(format!("invalid apk from channel: {e}"));
        }
        let artifact = OtaArtifact {
            artifact_id: manifest.sha256.clone(),
            sha256: manifest.sha256.clone(),
            size,
            version_code: Some(manifest.version_code),
            version: Some(manifest.version.clone()),
            source: "channel".into(),
            added_ms: crate::id::now_ms(),
        };
        let dest = self.cache_apk_path(&manifest.sha256);
        if tokio::fs::try_exists(&dest).await.unwrap_or(false) {
            let _ = tokio::fs::remove_file(&dest).await;
        }
        tokio::fs::rename(&staged, &dest)
            .await
            .map_err(|e| format!("cache write: {e}"))?;
        let this = Arc::clone(self);
        let artifact_for_reg = artifact.clone();
        tokio::task::spawn_blocking(move || {
            this.register_artifact(&artifact_for_reg);
            this.enforce_cache_cap();
        })
        .await
        .map_err(|e| format!("ota cache finalize join: {e}"))?;
        Ok(artifact)
    }

    // -- tokens and download ------------------------------------------------

    /// Issue the one-time download URL for a device and move the state
    /// machine into `pushing` after the command frame goes out.
    pub fn apply(
        &self,
        device: &str,
        artifact_id: &str,
        version_code_override: Option<u32>,
    ) -> Result<TokenReceipt, OtaApplyError> {
        // Device eligibility first: the 409 semantics (not capable, offline,
        // already in flight) are about the DEVICE, per the fixed contract.
        if !self
            .hub
            .device_supports(device, OTA_SELF_INSTALL_CAPABILITY)
        {
            return Err(OtaApplyError::Conflict(format!(
                "device '{device}' does not declare {OTA_SELF_INSTALL_CAPABILITY}"
            )));
        }
        if self.hub.device_peer_ip(device).is_none() {
            return Err(OtaApplyError::Conflict(format!(
                "device '{device}' is not connected"
            )));
        }
        if !self.hub.device_online(device) {
            return Err(OtaApplyError::Conflict(format!(
                "device '{device}' is offline"
            )));
        }
        {
            let inner = lock(&self.inner);
            if inner
                .devices
                .get(device)
                .is_some_and(|o| o.state.is_in_flight())
            {
                return Err(OtaApplyError::Conflict(format!(
                    "an OTA is already in flight for '{device}'"
                )));
            }
        }
        let artifact = self.artifact(artifact_id).ok_or_else(|| {
            OtaApplyError::BadRequest(format!("unknown artifact '{artifact_id}'"))
        })?;
        let path = self.cache_apk_path(&artifact.sha256);
        if !path.exists() {
            return Err(OtaApplyError::BadRequest(format!(
                "artifact '{}' is registered but its cache file is gone; fetch or upload again",
                artifact_id
            )));
        }
        let version_code = artifact
            .version_code
            .or(version_code_override)
            .ok_or_else(|| {
                OtaApplyError::BadRequest(
                    "artifact has no version_code (raw upload); pass version_code explicitly"
                        .into(),
                )
            })?;
        // LOCK ORDER (R1 field blocker #2, serial-136): `hub.state` may be
        // taken BEFORE `ota.inner`, never the inverse. The hub reader holds
        // `hub.state` for every inbound frame — the real producer's progress
        // echo arrives while a console status poll is polling — so a nested
        // `hub.state` acquisition inside the `ota.inner` critical section is
        // an ABBA deadlock. The peer IP and the download URL are built HERE,
        // before the lock, and passed in.
        let token_peer_ip = self.hub.device_peer_ip(device);
        let token = crate::id::next("otadl");
        let url = build_download_url(&self.hub, device, &token);
        let mut inner = lock(&self.inner);
        // Atomic TOCTOU re-check inside the same critical section that claims
        // `OtaState::Preparing` so two concurrent `apply()` calls cannot race.
        if inner
            .devices
            .get(device)
            .is_some_and(|o| o.state.is_in_flight())
        {
            return Err(OtaApplyError::Conflict(format!(
                "an OTA is already in flight for '{device}'"
            )));
        }
        // One outstanding token per device: a fresh apply invalidates the
        // previous URL so an old link can never serve a new dispatch.
        inner.tokens.retain(|_, t| t.device != device);
        let now = crate::id::now_ms();
        let now_instant = std::time::Instant::now();
        let expires_ms = now + inner.token_ttl_ms;
        let expires_at = now_instant + std::time::Duration::from_millis(inner.token_ttl_ms);
        inner.tokens.insert(
            token.clone(),
            DownloadToken {
                device: device.to_string(),
                sha256: artifact.sha256.clone(),
                expires_at,
                remaining_uses: DOWNLOAD_TOKEN_MAX_USES,
                peer_ip: token_peer_ip.map(|ip| ip.to_canonical()),
            },
        );
        inner.devices.insert(
            device.to_string(),
            DeviceOta {
                state: OtaState::Preparing,
                stage: None,
                percent: None,
                error: None,
                version_code: None,
                target_sha256: artifact.sha256.clone(),
                target_version_code: version_code,
                updated_at: now,
                updated_instant: now_instant,
                timed_out: false,
            },
        );
        drop(inner);
        if let Err(e) = self
            .hub
            .ota_upgrade(device, &url, &artifact.sha256, version_code)
        {
            let mut inner = lock(&self.inner);
            inner.tokens.retain(|_, t| t.device != device);
            if let Some(ota) = inner.devices.get_mut(device) {
                ota.state = OtaState::Failed;
                ota.error = Some(e.clone());
                ota.updated_at = crate::id::now_ms();
                ota.updated_instant = std::time::Instant::now();
            }
            // The frame never went out (queue full / connection gone):
            // honest 409, not a phantom dispatch.
            return Err(OtaApplyError::Conflict(format!("dispatch failed: {e}")));
        }
        let mut inner = lock(&self.inner);
        if let Some(ota) = inner.devices.get_mut(device) {
            // Only advance `Preparing -> Pushing`; if the gateway already
            // echoed `downloading`/`verifying`/`failed` before we re-acquired
            // the lock, never regress it back to `Pushing`.
            if ota.state == OtaState::Preparing {
                ota.state = OtaState::Pushing;
                ota.updated_at = crate::id::now_ms();
                ota.updated_instant = std::time::Instant::now();
            }
        }
        Ok(TokenReceipt {
            token,
            device: device.to_string(),
            url,
            expires_ms,
        })
    }

    /// Validate a download token without decrementing `remaining_uses`.
    /// Used by the HTTP handler so range validation (`416 Range Not Satisfiable`)
    /// does not burn download retries.
    pub fn validate_token(
        &self,
        token: &str,
        requesting_ip: Option<std::net::IpAddr>,
    ) -> Result<PathBuf, String> {
        let now_instant = std::time::Instant::now();
        let mut inner = lock(&self.inner);
        inner
            .tokens
            .retain(|_, t| t.expires_at > now_instant && t.remaining_uses > 0);
        let record = inner
            .tokens
            .get(token)
            .ok_or_else(|| "unknown or expired token".to_string())?;
        if let (Some(issued), Some(peer)) = (record.peer_ip, requesting_ip) {
            let issued = issued.to_canonical();
            let peer = peer.to_canonical();
            if issued != peer {
                return Err(format!(
                    "token is bound to device '{}' (dialed from {})",
                    record.device, issued
                ));
            }
        }
        let path = self.cache_apk_path(&record.sha256);
        if !path.exists() {
            return Err("artifact file missing".into());
        }
        Ok(path)
    }

    /// Consume one bounded use of a download token. Errors name the reason:
    /// unknown (never issued), used, expired, or a binding mismatch.
    ///
    /// The binding is BOTH the issuing device AND the peer IP that device's
    /// gateway connection dialed from (contract v0.36): the gateway fetches
    /// its APK over the same host it reached the core on, so a token that
    /// surfaces anywhere else must be refused. When the HTTP server cannot
    /// see the requester's IP (in-process tests without ConnectInfo), only
    /// the device binding is enforceable and the IP check is skipped.
    pub fn consume_token(
        &self,
        token: &str,
        requesting_ip: Option<std::net::IpAddr>,
    ) -> Result<PathBuf, String> {
        let now_instant = std::time::Instant::now();
        let mut inner = lock(&self.inner);
        // TTL and remaining uses first: an expired or exhausted token is
        // removed even before lookup.
        inner
            .tokens
            .retain(|_, t| t.expires_at > now_instant && t.remaining_uses > 0);
        let (sha, remove_after) = {
            let record = inner
                .tokens
                .get_mut(token)
                .ok_or_else(|| "unknown or expired token".to_string())?;
            if let (Some(issued), Some(peer)) = (record.peer_ip, requesting_ip) {
                let issued = issued.to_canonical();
                let peer = peer.to_canonical();
                if issued != peer {
                    return Err(format!(
                        "token is bound to device '{}' (dialed from {})",
                        record.device, issued
                    ));
                }
            }
            let sha = record.sha256.clone();
            let path = self.cache_apk_path(&sha);
            if !path.exists() {
                return Err("artifact file missing".into());
            }
            record.remaining_uses = record.remaining_uses.saturating_sub(1);
            (sha, record.remaining_uses == 0)
        };
        if remove_after {
            inner.tokens.remove(token);
        }
        Ok(self.cache_apk_path(&sha))
    }

    /// Live tokens left (diagnostics/tests).
    pub fn outstanding_tokens(&self, device: &str) -> usize {
        let inner = lock(&self.inner);
        inner.tokens.values().filter(|t| t.device == device).count()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn cache_apk_path(cache_dir: &Path, sha256: &str) -> PathBuf {
    cache_dir.join(format!("{sha256}.apk"))
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn validate_manifest(m: &ChannelManifest) -> Result<(), String> {
    if !is_sha256_hex(&m.sha256) {
        return Err("version.json sha256 must be 64 lowercase hex chars".into());
    }
    if !m.url.starts_with("http://") && !m.url.starts_with("https://") {
        return Err("version.json url must be http(s)".into());
    }
    if m.version_code == 0 {
        return Err("version.json version_code must be a positive integer".into());
    }
    if m.size == 0 || m.size > OTA_MAX_ARTIFACT_BYTES {
        return Err(format!(
            "version.json size must be 1..{OTA_MAX_ARTIFACT_BYTES} bytes"
        ));
    }
    Ok(())
}

const OTA_MAX_MANIFEST_BYTES: usize = 64 * 1024;

fn ota_allow_loopback_channel() -> bool {
    cfg!(test)
        || std::env::var("HM_OTA_ALLOW_LOOPBACK_CHANNEL")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

fn validate_channel_url_with(raw: &str, allow_loopback: bool) -> Result<(), String> {
    crate::tool::http::validate_outbound_url(
        raw,
        crate::tool::http::OutboundPolicy::PublicOrLan { allow_loopback },
    )
    .map(|_| ())
    .map_err(|e| format!("invalid channel url: {e}"))
}

/// Validate an OTA channel/APK URL against SSRF hazards using
/// [`crate::tool::http::OutboundPolicy::PublicOrLan`]:
/// - only `http://` and `https://` are allowed (no userinfo);
/// - cloud metadata / link-local (`169.254.0.0/16`, `fe80::/10`,
///   `[::ffff:169.254.169.254]`, `fd00:ec2::254`, metadata hostnames),
///   CGNAT (`100.64.0.0/10`), and unspecified/multicast/broadcast addresses
///   are always rejected;
/// - loopback (`127.0.0.0/8`, `::1`, `[::ffff:127.0.0.1]`, `localhost`) is
///   rejected in production unless `HM_OTA_ALLOW_LOOPBACK_CHANNEL=1`
///   (always allowed in `#[cfg(test)]`).
pub(crate) fn validate_channel_url(raw: &str) -> Result<(), String> {
    validate_channel_url_with(raw, ota_allow_loopback_channel())
}

fn build_ota_http_client(timeout: std::time::Duration) -> Result<reqwest::Client, String> {
    build_ota_http_client_inner(
        timeout,
        ota_allow_loopback_channel(),
        ota_allow_loopback_channel(),
    )
}

fn build_ota_http_client_inner(
    timeout: std::time::Duration,
    dns_allow_loopback: bool,
    redirect_allow_loopback: bool,
) -> Result<reqwest::Client, String> {
    let policy = crate::tool::http::OutboundPolicy::PublicOrLan {
        allow_loopback: dns_allow_loopback,
    };
    let redirect = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("too many redirects");
        }
        match validate_channel_url_with(attempt.url().as_str(), redirect_allow_loopback) {
            Ok(()) => attempt.follow(),
            Err(err) => attempt.error(err),
        }
    });
    crate::tool::http::apply_policy_resolver(reqwest::Client::builder(), policy)
        .redirect(redirect)
        .timeout(timeout)
        .build()
        .map_err(|e| format!("http client: {e}"))
}

async fn fetch_text_capped(url: &str, max_bytes: usize) -> Result<String, String> {
    use futures::StreamExt;
    let res = build_ota_http_client(std::time::Duration::from_secs(30))?
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("channel fetch: {e}"))?;
    let mut buf = Vec::new();
    let mut stream = res.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("channel read: {e}"))?;
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("version.json exceeds {max_bytes} byte limit"));
        }
        buf.extend_from_slice(&chunk);
    }
    String::from_utf8(buf).map_err(|e| format!("version.json utf-8: {e}"))
}

/// Format an IP address for an HTTP URL host (canonicalizing IPv4-mapped IPv6
/// and bracketing true IPv6 literals).
fn format_url_host(ip: std::net::IpAddr) -> String {
    match ip.to_canonical() {
        std::net::IpAddr::V4(v4) => v4.to_string(),
        std::net::IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

/// Build the one-time download URL on the Core host IP that accepted the
/// gateway's TCP connection (`local_addr`, never the gateway's own `peer_addr`):
/// loopback stays `127.0.0.1` in standalone mode, and Core's LAN/Tailscale IP
/// is advertised in household mode. Port = `HM_BIND` (or the 8930 default).
fn build_download_url(hub: &DeviceHub, device: &str, token: &str) -> String {
    let host = hub
        .device_local_ip(device)
        .filter(|ip| !ip.is_unspecified())
        .map(format_url_host)
        .unwrap_or_else(|| "127.0.0.1".into());
    let port = std::env::var("HM_BIND")
        .ok()
        .and_then(|b| b.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()))
        .unwrap_or(8930);
    format!("http://{host}:{port}/ota/file/{token}")
}

/// Stream a URL to `dest`, hashing SHA-256 in a single pass. Enforces the byte
/// cap while streaming (a lying Content-Length cannot buffer past the limit).
async fn download_and_hash(
    url: &str,
    dest: &Path,
    max_bytes: u64,
) -> Result<(u64, String), String> {
    use futures::StreamExt;
    use tokio::io::AsyncWriteExt;
    let res = build_ota_http_client(std::time::Duration::from_secs(300))?
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("apk download: {e}"))?;
    let mut out = tokio::fs::File::create(dest)
        .await
        .map_err(|e| format!("staging create: {e}"))?;
    let mut hasher = Sha256::new();
    let mut written: u64 = 0;
    let mut stream = res.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("apk read: {e}"))?;
        written = written.saturating_add(chunk.len() as u64);
        if written > max_bytes {
            drop(out);
            let _ = tokio::fs::remove_file(dest).await;
            return Err(format!("apk exceeds {max_bytes} byte limit"));
        }
        hasher.update(&chunk);
        if let Err(e) = out.write_all(&chunk).await {
            drop(out);
            let _ = tokio::fs::remove_file(dest).await;
            return Err(format!("staging write: {e}"));
        }
    }
    out.flush()
        .await
        .map_err(|e| format!("staging flush: {e}"))?;
    drop(out);
    Ok((written, format!("{:x}", hasher.finalize())))
}

/// Stream a file's sha256 (hex) to `sink`, enforcing `max_bytes`.
pub fn hash_file_streaming(path: &Path, max_bytes: u64) -> Result<(String, u64), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("open: {e}"))?;
    let mut reader = std::io::BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = std::io::Read::read(&mut reader, &mut buf).map_err(|e| format!("read: {e}"))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(format!("payload exceeds {max_bytes} byte limit"));
        }
        hasher.update(&buf[..n]);
    }
    Ok((format!("{:x}", hasher.finalize()), total))
}

/// APK validation without aapt (agreed byte-scan approach):
/// 1. a ZIP (`PK\x03\x04` magic) that contains `AndroidManifest.xml`;
/// 2. the literal package string `homes.mymate.gateway` in the binary AXML.
///
/// Binary AXML stores strings UTF-16LE, so the needle is scanned in both the
/// UTF-16LE encoding (what a real manifest carries) and raw ASCII (what a
/// hand-built or minified fixture carries). Scanning is chunked with a
/// needle-length overlap so a match across a chunk boundary is still found.
pub fn validate_apk_file(path: &Path, max_bytes: u64) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("stat: {e}"))?;
    if meta.len() > max_bytes {
        return Err(format!("apk exceeds {max_bytes} byte limit"));
    }
    if meta.len() < 4 {
        return Err("not a zip: too small".into());
    }
    let mut magic = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic))
        .map_err(|e| format!("open: {e}"))?;
    if magic != [0x50, 0x4b, 0x03, 0x04] {
        return Err("not a zip: bad magic".into());
    }
    let package_utf16: Vec<u8> = EXPECTED_PACKAGE
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let needles: [&[u8]; 3] = [
        b"AndroidManifest.xml",
        EXPECTED_PACKAGE.as_bytes(),
        &package_utf16,
    ];
    let mut found = [false; 3];
    // Chunked scan with a carry buffer so a needle straddling a read
    // boundary is still found; the buffer never exceeds chunk + needle.
    let keep = needles
        .iter()
        .map(|n| n.len().saturating_sub(1))
        .max()
        .unwrap_or(0);
    let mut carry: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 128 * 1024];
    let mut file = std::fs::File::open(path).map_err(|e| format!("open: {e}"))?;
    use std::io::Read;
    loop {
        let n = file.read(&mut chunk).map_err(|e| format!("read: {e}"))?;
        if n == 0 {
            break;
        }
        carry.extend_from_slice(&chunk[..n]);
        for (i, needle) in needles.iter().enumerate() {
            if !found[i]
                && carry.len() >= needle.len()
                && carry.windows(needle.len()).any(|w| w == *needle)
            {
                found[i] = true;
            }
        }
        if found.iter().all(|f| *f) {
            return Ok(());
        }
        if carry.len() > keep {
            carry.drain(..carry.len() - keep);
        }
    }
    if !found[0] {
        return Err("not an apk: AndroidManifest.xml not found in the zip".into());
    }
    if !found[1] && !found[2] {
        return Err(format!(
            "not a {EXPECTED_PACKAGE} apk: package string not found in binary AXML"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
