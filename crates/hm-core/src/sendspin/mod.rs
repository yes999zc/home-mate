//! Built-in Sendspin v1 audio cast receiver powered by one-way reuse of
//! `open-cast-rx` (`Apache-2.0 OR MIT`, `features = ["sendspin"]` only).
//!
//! Design boundaries:
//! - Opt-in and disabled by default (`sendspin.enabled = false`): zero network
//!   activity or background sockets until enabled with a validated LAN URL.
//! - Phase 1 is single-target direct connect (client-initiated WebSocket to
//!   e.g. Music Assistant `2.11.1+`), structured cleanly so multi-gateway
//!   support can be added later without changing the adapter contract.
//! - Decoded `pcm_s16le` flows directly from `CastSink::push_audio` into
//!   `MusicRuntime::start_pcm_stream` (shared gateway `media` pipeline) — zero
//!   HTTP loopback, zero double decoding, full wake-takeover / barge-in /
//!   `volume_cap` integration.
//! - Playback timing note: current `hm-core` gateway frames (`PlayBegin` /
//!   `PlayChunk` / `PlayEnd`) do not carry scheduled `play_at_us` timestamps,
//!   so Phase 1 delivers direct playback plus bidirectional state, volume, and
//!   2D Kalman clock-sync telemetry (`CastTimeSyncSample`); tight multi-room
//!   scheduled play-at-time sync is deferred until gateway frames carry
//!   timestamps.
//! - `sendspin-mdns` (`if-addrs` -> `getifaddrs`, Android API 24+) and `dlna`
//!   (`symphonia 0.6`) are intentionally NOT enabled here so Android 5.1 R1
//!   (API 21) and the 32 MiB OTA size gate remain cleanly satisfied.

pub mod adapter;

#[cfg(test)]
mod tests;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use open_cast_rx::sendspin::{
    decode_b64url_32, default_supported_formats, encode_b64url_32, AudioFormatSpec,
    DefaultPairingHandler, DeviceInfo, InMemoryPairingStore, SendspinClient, SendspinCodec,
    SendspinConfig as RxSendspinConfig, StaticKeypair,
};
use open_cast_rx::{
    CastCancelToken, CastStateFeedback, PauseReason, StdMonotonicClock, StopReason, UrlGuard,
    UrlPolicy,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::api::AppState;
use crate::config::{
    redacted_server_host, validate_sendspin_url, SendspinConfig, SENDSPIN_KEYPAIR_SECRET,
};
use crate::gateway::DeviceEvent;
use crate::profile::RuntimeProfile;
use crate::tool::music::{MediaState, MediaStateEventKind, Source};

pub use adapter::{HmSendspinSink, SendspinTelemetry, SendspinTimeSyncSnapshot};

/// Upper bound waited for `CastCancelToken` graceful shutdown (`client/goodbye`
/// and `on_session_disconnected`) before force-aborting the task and clearing
/// `connected = false` as defense-in-depth.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
struct DesiredClientSpec {
    server_url: String,
    friendly_name: String,
    device_id: String,
    device_model: String,
    unpaired_access: bool,
    output_delay_ms: u32,
    psk_fingerprint: Option<String>,
}

struct ActiveClient {
    spec: DesiredClientSpec,
    sink: Arc<HmSendspinSink>,
    cancel: CastCancelToken,
    task: tokio::task::JoinHandle<()>,
}

enum ReconcileCmd {
    Reconcile,
    Shutdown(tokio::sync::oneshot::Sender<()>),
}

/// Manages the lifecycle of the Sendspin v1 receiver client(s) inside `hm-core`.
pub struct SendspinService {
    http_port: AtomicU16,
    reconcile_tx: Mutex<Option<tokio::sync::mpsc::Sender<ReconcileCmd>>>,
    /// Shared active sink/telemetry snapshot for lock-free API readback and
    /// event forwarding (single target in Phase 1).
    active_sink: Mutex<Option<(String, String, Arc<HmSendspinSink>)>>,
    last_error: Mutex<Option<String>>,
    profile: RuntimeProfile,
}

impl SendspinService {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            http_port: AtomicU16::new(8930),
            reconcile_tx: Mutex::new(None),
            active_sink: Mutex::new(None),
            last_error: Mutex::new(None),
            profile: RuntimeProfile::from_env(),
        })
    }

    pub fn http_port(&self) -> u16 {
        self.http_port.load(Ordering::Relaxed)
    }

    pub fn set_http_port(&self, port: u16) {
        self.http_port.store(port, Ordering::Relaxed);
    }

    pub fn reconcile_config(&self) {
        if let Some(tx) =
            crate::lock_or_recover(&self.reconcile_tx, "sendspin.reconcile_tx").clone()
        {
            let _ = tx.try_send(ReconcileCmd::Reconcile);
        }
    }

    /// Gracefully shut down any active Sendspin receiver session via
    /// `CastCancelToken` (`client/goodbye` + `on_session_disconnected`),
    /// bounded by `SHUTDOWN_GRACE`.
    pub async fn shutdown(&self) {
        let tx = crate::lock_or_recover(&self.reconcile_tx, "sendspin.reconcile_tx").clone();
        if let Some(tx) = tx {
            let (done_tx, done_rx) = tokio::sync::oneshot::channel();
            let sent =
                tokio::time::timeout(SHUTDOWN_GRACE, tx.send(ReconcileCmd::Shutdown(done_tx)))
                    .await;
            if matches!(sent, Ok(Ok(()))) {
                let _ = tokio::time::timeout(SHUTDOWN_GRACE + Duration::from_millis(500), done_rx)
                    .await;
            }
        }
        // Defense-in-depth: if the reconcile loop was never started or timed
        // out, ensure any active sink is marked disconnected.
        if let Some((_, _, sink)) =
            crate::lock_or_recover(&self.active_sink, "sendspin.active_sink").take()
        {
            sink.force_disconnected("shutdown");
        }
    }

    /// Start background reconciliation, gateway event watcher, and reverse
    /// `MusicRuntime` -> `CastStateFeedback` bridge. Dormant until enabled.
    pub fn start_background(self: &Arc<Self>, state: Arc<AppState>, bind: SocketAddr) {
        self.set_http_port(bind.port());

        let (tx, mut rx) = tokio::sync::mpsc::channel::<ReconcileCmd>(32);
        *crate::lock_or_recover(&self.reconcile_tx, "sendspin.reconcile_tx") = Some(tx.clone());

        // Main reconcile worker owns the ActiveClient JoinHandle so stop/start
        // transitions are serialized and always tear down cleanly via CastCancelToken.
        {
            let svc = self.clone();
            let st = state.clone();
            tokio::spawn(async move {
                let mut current: Option<ActiveClient> = None;
                // Initial reconcile on startup (no-op when disabled).
                svc.reconcile_once(&st, &mut current).await;
                while let Some(cmd) = rx.recv().await {
                    match cmd {
                        ReconcileCmd::Reconcile => {
                            svc.reconcile_once(&st, &mut current).await;
                        }
                        ReconcileCmd::Shutdown(done) => {
                            svc.stop_active(&mut current).await;
                            let _ = done.send(());
                            break;
                        }
                    }
                }
                svc.stop_active(&mut current).await;
            });
        }

        // Watch gateway join/leave and volume confirmations.
        {
            let svc = self.clone();
            let st = state.clone();
            let mut dev_rx = state.hub.subscribe_control();
            let tx_dev = tx.clone();
            tokio::spawn(async move {
                loop {
                    match dev_rx.recv().await {
                        Ok(DeviceEvent::DeviceJoined { .. } | DeviceEvent::DeviceLeft { .. }) => {
                            let _ = tx_dev.try_send(ReconcileCmd::Reconcile);
                        }
                        Ok(DeviceEvent::VolumeStage { .. }) => {
                            if let Some((dev_id, _, sink)) =
                                crate::lock_or_recover(&svc.active_sink, "sendspin.active_sink")
                                    .clone()
                            {
                                if let Some(live) = read_device_volume(&st, &dev_id) {
                                    sink.on_local_volume_changed(live);
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let _ = tx_dev.try_send(ReconcileCmd::Reconcile);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }

        // Watch MusicRuntime state transitions for Source::Sendspin so voice
        // wake-takeover pause, auto-resume, and human retreat propagate back
        // through CastStateFeedback without fighting local voice controls.
        {
            let svc = self.clone();
            let mut media_rx = state.music.subscribe_media_events();
            tokio::spawn(async move {
                loop {
                    match media_rx.recv().await {
                        Ok(ev) => {
                            if ev.source != Source::Sendspin {
                                continue;
                            }
                            if ev
                                .reason
                                .as_deref()
                                .is_some_and(|r| r.starts_with("sendspin_"))
                            {
                                continue;
                            }
                            let maybe_sink =
                                crate::lock_or_recover(&svc.active_sink, "sendspin.active_sink")
                                    .as_ref()
                                    .filter(|(dev, _, _)| dev == &ev.device)
                                    .map(|(_, _, sink)| sink.clone());
                            let Some(sink) = maybe_sink else {
                                continue;
                            };
                            match ev.kind {
                                MediaStateEventKind::Paused => {
                                    let reason = match ev.reason.as_deref() {
                                        Some("wake_takeover" | "wake_takeover_retry") => {
                                            PauseReason::VoiceTakeover
                                        }
                                        _ => PauseReason::ManualLocal,
                                    };
                                    sink.on_local_paused(reason);
                                }
                                MediaStateEventKind::Resumed => {
                                    sink.on_local_resumed();
                                }
                                MediaStateEventKind::Stopped => {
                                    let reason = match ev.reason.as_deref() {
                                        Some("retreat") => StopReason::Retreat,
                                        _ => StopReason::VoicePreempt,
                                    };
                                    sink.on_local_stopped(reason);
                                }
                                MediaStateEventKind::Started | MediaStateEventKind::NaturalEnd => {}
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
    }

    async fn stop_active(&self, current: &mut Option<ActiveClient>) {
        let Some(active) = current.take() else {
            return;
        };
        crate::lock_or_recover(&self.active_sink, "sendspin.active_sink").take();
        active.cancel.cancel();
        let sink_guard = active.sink.clone();
        let mut task = active.task;
        if tokio::time::timeout(SHUTDOWN_GRACE, &mut task)
            .await
            .is_err()
        {
            task.abort();
            sink_guard.force_disconnected("shutdown_timeout_aborted");
        } else {
            // Ensure connected flag is cleared even if the task exited via an
            // early connect-error path before `on_session_connected` ever ran.
            sink_guard.force_disconnected("");
        }
    }

    async fn reconcile_once(&self, state: &Arc<AppState>, current: &mut Option<ActiveClient>) {
        let cfg = state.config.sendspin().unwrap_or_default();
        if !cfg.enabled || cfg.server_url.trim().is_empty() {
            self.stop_active(current).await;
            *crate::lock_or_recover(&self.last_error, "sendspin.last_error") = None;
            return;
        }

        let allow_loopback = state.store.allows_loopback_public();
        let core_http_port = self.http_port();
        if let Err(err) = validate_sendspin_url(&cfg.server_url, allow_loopback, core_http_port) {
            self.stop_active(current).await;
            *crate::lock_or_recover(&self.last_error, "sendspin.last_error") = Some(err);
            return;
        }

        let (device_id, device_model, device_label, initial_vol) =
            match resolve_target_device(state, &cfg.target_device) {
                Ok(target) => target,
                Err(msg) => {
                    self.stop_active(current).await;
                    *crate::lock_or_recover(&self.last_error, "sendspin.last_error") = Some(msg);
                    return;
                }
            };

        let friendly_name = resolve_friendly_name(state, &cfg, &device_label);
        let psk_raw = state.config.sendspin_psk().ok().flatten();
        let psk_fingerprint = psk_raw
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| format!("{:x}", Sha256::digest(v.as_bytes())));

        let desired = DesiredClientSpec {
            server_url: cfg.server_url.clone(),
            friendly_name: friendly_name.clone(),
            device_id: device_id.clone(),
            device_model: device_model.clone(),
            unpaired_access: cfg.unpaired_access,
            output_delay_ms: cfg.output_delay_ms,
            psk_fingerprint,
        };

        if current
            .as_ref()
            .is_some_and(|a| a.spec == desired && !a.task.is_finished())
        {
            return;
        }

        self.stop_active(current).await;

        let keypair = match load_or_create_keypair(&state.store) {
            Ok(kp) => kp,
            Err(err) => {
                *crate::lock_or_recover(&self.last_error, "sendspin.last_error") = Some(err);
                return;
            }
        };
        let client_id = keypair.id();

        let store = match build_pairing_store(psk_raw.as_deref()) {
            Ok(s) => Arc::new(s),
            Err(err) => {
                *crate::lock_or_recover(&self.last_error, "sendspin.last_error") = Some(err);
                return;
            }
        };

        let initial_vol_pct = (initial_vol.unwrap_or(0.5).clamp(0.0, 1.0) * 100.0).round() as u8;
        let (feedback_tx, feedback_rx) =
            CastStateFeedback::channel(initial_vol_pct, false, cfg.output_delay_ms, 32);
        let clock = Arc::new(StdMonotonicClock::new());
        let sink = Arc::new(HmSendspinSink::new(
            device_id.clone(),
            state.music.clone(),
            state.voice.clone(),
            feedback_tx,
            clock.clone(),
            initial_vol_pct,
            false,
        ));

        let mut rx_cfg = RxSendspinConfig::new(friendly_name, keypair);
        rx_cfg.unpaired_access = cfg.unpaired_access;
        rx_cfg.enable_artwork = false;
        rx_cfg.enable_metadata = true;
        rx_cfg.enable_controller = true;
        rx_cfg.device_info = Some(DeviceInfo {
            product_name: Some(truncate_utf8(&device_model, 64)),
            manufacturer: Some("Home Mate".to_owned()),
            software_version: Some(truncate_utf8(crate::CORE_VERSION, 64)),
            mac_address: None,
        });
        if self.profile.is_low_ram() {
            rx_cfg.ram_budget_bytes = 192 * 1024;
            rx_cfg.supported_formats = low_ram_supported_formats();
        } else {
            rx_cfg.ram_budget_bytes = 256 * 1024;
            rx_cfg.supported_formats = default_supported_formats();
        }
        rx_cfg.url_guard = UrlGuard::new(UrlPolicy::LanOnly)
            .with_schemes(&["ws", "wss"])
            .with_block_loopback(!allow_loopback)
            .block_self_port(core_http_port);

        let cancel = CastCancelToken::new();
        let pairing_handler = Arc::new(DefaultPairingHandler);
        let url_for_task = desired.server_url.clone();
        let sink_for_task = sink.clone();
        let cancel_for_task = cancel.clone();

        let task = tokio::spawn(async move {
            if let Err(err) = SendspinClient::run_client_initiated(
                &url_for_task,
                rx_cfg,
                sink_for_task.clone(),
                feedback_rx,
                clock,
                store,
                pairing_handler,
                cancel_for_task,
            )
            .await
            {
                tracing::warn!(error = %err, "sendspin client loop exited with error");
                sink_for_task.force_disconnected(&err.to_string());
            }
        });

        *crate::lock_or_recover(&self.active_sink, "sendspin.active_sink") =
            Some((device_id, client_id.clone(), sink.clone()));
        *crate::lock_or_recover(&self.last_error, "sendspin.last_error") = None;

        *current = Some(ActiveClient {
            spec: desired,
            sink,
            cancel,
            task,
        });
    }

    /// Runtime telemetry snapshot returned alongside `GET/PUT /api/v0/config/sendspin`.
    pub fn runtime_snapshot(&self, state: &AppState) -> Value {
        let cfg = state.config.sendspin().unwrap_or_default();
        let server_host = redacted_server_host(&cfg.server_url);
        let service_err = crate::lock_or_recover(&self.last_error, "sendspin.last_error").clone();

        if let Some((dev_id, client_id, sink)) =
            crate::lock_or_recover(&self.active_sink, "sendspin.active_sink").clone()
        {
            let t = sink.telemetry();
            let transport_state = match state.music.media_progress(&dev_id) {
                Some((MediaState::Playing, _, track)) if track.source == Source::Sendspin => {
                    "PLAYING"
                }
                Some((MediaState::Paused, _, track)) if track.source == Source::Sendspin => {
                    "PAUSED"
                }
                _ => "IDLE",
            };
            let last_error = t.last_error.or(service_err);
            return json!({
                "running": cfg.enabled,
                "connected": t.connected,
                "server_host": server_host,
                "client_id": client_id,
                "peer_name": t.peer_name,
                "active_target": dev_id,
                "transport_state": transport_state,
                "current_title": t.current_title,
                "current_artist": t.current_artist,
                "volume_pct": t.volume_pct,
                "muted": t.muted,
                "time_sync": t.time_sync,
                "last_error": last_error,
                "scheduled_sync": false,
            });
        }

        let client_id = existing_client_id(&state.store).unwrap_or_default();
        json!({
            "running": false,
            "connected": false,
            "server_host": server_host,
            "client_id": client_id,
            "peer_name": "",
            "active_target": Value::Null,
            "transport_state": "IDLE",
            "current_title": "",
            "current_artist": "",
            "volume_pct": Value::Null,
            "muted": false,
            "time_sync": Value::Null,
            "last_error": service_err,
            "scheduled_sync": false,
        })
    }
}

fn low_ram_supported_formats() -> Vec<AudioFormatSpec> {
    vec![
        AudioFormatSpec {
            codec: SendspinCodec::Pcm,
            channels: 1,
            sample_rate: 48_000,
            bit_depth: 16,
        },
        AudioFormatSpec {
            codec: SendspinCodec::Pcm,
            channels: 1,
            sample_rate: 44_100,
            bit_depth: 16,
        },
        AudioFormatSpec {
            codec: SendspinCodec::Pcm,
            channels: 2,
            sample_rate: 48_000,
            bit_depth: 16,
        },
        AudioFormatSpec {
            codec: SendspinCodec::Pcm,
            channels: 2,
            sample_rate: 44_100,
            bit_depth: 16,
        },
    ]
}

fn load_or_create_keypair(store: &crate::store::Store) -> Result<StaticKeypair, String> {
    if let Ok(Some(raw)) = store.secret_get(SENDSPIN_KEYPAIR_SECRET) {
        if let Ok(bytes) = decode_b64url_32(raw.trim()) {
            if let Ok(kp) = StaticKeypair::from_private_bytes(bytes) {
                return Ok(kp);
            }
        }
    }
    let kp = StaticKeypair::generate().map_err(|e| format!("sendspin keypair gen failed: {e}"))?;
    let encoded = encode_b64url_32(kp.private_bytes());
    store
        .secret_set(SENDSPIN_KEYPAIR_SECRET, &encoded)
        .map_err(|e| format!("sendspin keypair persist failed: {e}"))?;
    Ok(kp)
}

fn existing_client_id(store: &crate::store::Store) -> Option<String> {
    let raw = store.secret_get(SENDSPIN_KEYPAIR_SECRET).ok()??;
    let bytes = decode_b64url_32(raw.trim()).ok()?;
    Some(StaticKeypair::from_private_bytes(bytes).ok()?.id())
}

fn build_pairing_store(psk_raw: Option<&str>) -> Result<InMemoryPairingStore, String> {
    if let Some(secret) = psk_raw.map(str::trim).filter(|v| !v.is_empty()) {
        let psk_bytes: [u8; 32] = match decode_b64url_32(secret) {
            Ok(b) => b,
            Err(_) => Sha256::digest(secret.as_bytes()).into(),
        };
        return Ok(InMemoryPairingStore::with_pairing_psk(psk_bytes, 5));
    }
    InMemoryPairingStore::new_random(5)
        .map_err(|e| format!("sendspin pairing store init failed: {e}"))
}

fn read_device_volume(state: &AppState, device_id: &str) -> Option<f64> {
    let snap = state.hub.snapshot();
    snap["devices"].as_array()?.iter().find_map(|d| {
        if d["stable_id"].as_str() == Some(device_id) {
            d["volume"].as_f64().map(|v| v.clamp(0.0, 1.0))
        } else {
            None
        }
    })
}

/// Resolve the Phase 1 single-target online `audio_out` gateway:
/// - Explicit `target_device`: must be online with `audio_out`.
/// - Empty `target_device`: binds a sole loopback gateway first (per-unit
///   speaker core), else a sole online non-loopback `audio_out` gateway; refuses
///   auto-binding when multiple non-loopback gateways are online so Core never
///   silently picks or switches targets.
fn resolve_target_device(
    state: &AppState,
    requested_target: &str,
) -> Result<(String, String, String, Option<f64>), String> {
    let snap = state.hub.snapshot();
    let wanted = requested_target.trim();
    let Some(arr) = snap["devices"].as_array() else {
        return Err(if wanted.is_empty() {
            "waiting for an online audio_out gateway".to_owned()
        } else {
            format!("configured target_device '{wanted}' is offline or lacks audio_out")
        });
    };
    let meta_map = state.config.device_meta().unwrap_or_default();

    let mut loopback = Vec::new();
    let mut remote = Vec::new();
    for d in arr {
        if !d["online"].as_bool().unwrap_or(false) {
            continue;
        }
        let has_audio_out = d["capabilities"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|c| c.as_str() == Some("audio_out")));
        if !has_audio_out {
            continue;
        }
        let Some(stable_id) = d["stable_id"].as_str() else {
            continue;
        };
        if !wanted.is_empty() && stable_id != wanted {
            continue;
        }
        let model = d["model"]
            .as_str()
            .unwrap_or("Home Mate Speaker")
            .to_owned();
        let volume = d["volume"].as_f64().map(|v| v.clamp(0.0, 1.0));
        let label = meta_map
            .get(stable_id)
            .map(|m| {
                let name = m.name.trim();
                let room = m.room.trim();
                if !name.is_empty() {
                    name.to_owned()
                } else if !room.is_empty() {
                    room.to_owned()
                } else {
                    stable_id.to_owned()
                }
            })
            .unwrap_or_else(|| stable_id.to_owned());
        let entry = (stable_id.to_owned(), model, label, volume);
        if state.hub.device_is_loopback(stable_id) {
            loopback.push(entry);
        } else {
            remote.push(entry);
        }
    }

    if !wanted.is_empty() {
        return loopback.into_iter().chain(remote).next().ok_or_else(|| {
            format!("configured target_device '{wanted}' is offline or lacks audio_out")
        });
    }

    if loopback.len() == 1 {
        return Ok(loopback.remove(0));
    }
    if loopback.len() > 1 {
        return Err("multiple online audio_out gateways; configure target_device".to_owned());
    }
    match remote.len() {
        0 => Err("waiting for an online audio_out gateway".to_owned()),
        1 => Ok(remote.remove(0)),
        _ => Err("multiple online audio_out gateways; configure target_device".to_owned()),
    }
}

fn resolve_friendly_name(state: &AppState, cfg: &SendspinConfig, device_label: &str) -> String {
    if !cfg.friendly_name.trim().is_empty() {
        return truncate_utf8(cfg.friendly_name.trim(), 64);
    }
    let prefix = state
        .config
        .prompt_preferences()
        .ok()
        .map(|p| p.assistant_name)
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| state.assistant_name.clone());
    let combined = if device_label.eq_ignore_ascii_case(&prefix) {
        prefix
    } else {
        format!("{prefix} · {device_label}")
    };
    truncate_utf8(&combined, 64)
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}
