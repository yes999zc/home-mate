//! Built-in UPnP / DLNA Digital Media Renderer (DMR) for Music Assistant
//! and DLNA casting apps.
//!
//! Design boundaries:
//! - Disabled by default (`dlna.enabled = false`). When disabled, all `/dlna/*`
//!   HTTP routes return `404` and SSDP ignores `M-SEARCH` packets.
//! - Each online gateway in `DeviceHub` is exposed as an independent UPnP
//!   `MediaRenderer:1` with a deterministic UDN derived from its `stable_id`.
//! - Audio playback runs exclusively through `MusicRuntime::start_dlna` (the
//!   shared `media` channel + `symphonia` decoder), so wake ducking, barge-in,
//!   voice pause/stop, and per-unit `volume_cap` work uniformly across all
//!   gateway families without ALSA contention.

pub mod http;
pub mod ssdp;
pub mod xml;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::api::AppState;
use crate::gateway::DeviceEvent;
use crate::tool::http::{validate_outbound_url, OutboundPolicy};
use crate::tool::music::{MediaState, MediaStateEventKind, Source};

const MAX_SUBSCRIBERS_PER_SERVICE: usize = 16;
const DEFAULT_GENA_TIMEOUT_SECS: u64 = 300;
const MIN_GENA_TIMEOUT_SECS: u64 = 60;
const MAX_GENA_TIMEOUT_SECS: u64 = 1800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenaService {
    AvTransport,
    RenderingControl,
    ConnectionManager,
}

#[derive(Debug, Clone)]
pub struct GenaSubscription {
    pub sid: String,
    pub callback: String,
    pub seq: u32,
    pub expires_at: Instant,
}

#[derive(Debug, Default)]
pub struct DeviceDlnaSlot {
    pub current_uri: String,
    pub current_metadata: String,
    pub current_title: String,
    pub current_artist: String,
    pub current_duration: String,
    pub next_uri: String,
    pub next_metadata: String,
    pub next_title: String,
    pub next_artist: String,
    pub next_duration: String,
    pub muted: bool,
    pub pre_mute_volume: Option<f64>,
    pub avt_subs: Vec<GenaSubscription>,
    pub rcs_subs: Vec<GenaSubscription>,
    pub cm_subs: Vec<GenaSubscription>,
}

impl DeviceDlnaSlot {
    pub fn subs_mut(&mut self, svc: GenaService) -> &mut Vec<GenaSubscription> {
        match svc {
            GenaService::AvTransport => &mut self.avt_subs,
            GenaService::RenderingControl => &mut self.rcs_subs,
            GenaService::ConnectionManager => &mut self.cm_subs,
        }
    }

    pub fn prune_expired(&mut self, now: Instant) {
        self.avt_subs.retain(|s| s.expires_at > now);
        self.rcs_subs.retain(|s| s.expires_at > now);
        self.cm_subs.retain(|s| s.expires_at > now);
    }

    pub fn subscriber_count(&self, now: Instant) -> usize {
        self.avt_subs
            .iter()
            .chain(self.rcs_subs.iter())
            .chain(self.cm_subs.iter())
            .filter(|s| s.expires_at > now)
            .count()
    }
}

#[derive(Debug, Clone)]
pub struct OnlineRendererInfo {
    pub device_id: String,
    pub friendly_name: String,
    pub model_name: String,
    pub udn: String,
    pub volume: Option<f64>,
}

#[derive(Debug)]
pub enum SsdpCommand {
    ReconcileEnabled,
    DeviceJoined(String),
    DeviceLeft(String),
}

pub struct DlnaService {
    slots: Mutex<HashMap<String, DeviceDlnaSlot>>,
    http_port: AtomicU16,
    ssdp_bound: AtomicBool,
    ssdp_error: Mutex<Option<String>>,
    ssdp_tx: Mutex<Option<tokio::sync::mpsc::Sender<SsdpCommand>>>,
    gena_client: reqwest::Client,
}

impl DlnaService {
    pub fn new(allow_loopback: bool) -> Arc<Self> {
        let lan_policy = OutboundPolicy::Lan {
            reject_public_ip_literals: true,
            allow_loopback,
        };
        let gena_client =
            crate::tool::http::apply_policy_resolver(reqwest::Client::builder(), lan_policy)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(3))
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap_or_default();

        Arc::new(Self {
            slots: Mutex::new(HashMap::new()),
            http_port: AtomicU16::new(8930),
            ssdp_bound: AtomicBool::new(false),
            ssdp_error: Mutex::new(None),
            ssdp_tx: Mutex::new(None),
            gena_client,
        })
    }

    pub fn http_port(&self) -> u16 {
        self.http_port.load(Ordering::Relaxed)
    }

    pub fn set_http_port(&self, port: u16) {
        self.http_port.store(port, Ordering::Relaxed);
    }

    pub(crate) fn set_ssdp_status(&self, bound: bool, error: Option<String>) {
        self.ssdp_bound.store(bound, Ordering::Relaxed);
        *crate::lock_or_recover(&self.ssdp_error, "dlna.ssdp_error") = error;
    }

    pub fn reconcile_config(&self) {
        if let Some(tx) = crate::lock_or_recover(&self.ssdp_tx, "dlna.ssdp_tx").clone() {
            let _ = tx.try_send(SsdpCommand::ReconcileEnabled);
        }
    }

    /// Start background SSDP responder (unless disabled by env) and subscribe
    /// to gateway join/leave + media state events for GENA `LastChange` pushes.
    pub fn start_background(self: &Arc<Self>, state: Arc<AppState>, bind: SocketAddr) {
        self.set_http_port(bind.port());

        let ssdp_disabled = std::env::var("HM_DLNA_SSDP_DISABLE")
            .ok()
            .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"));
        let ssdp_port = std::env::var("HM_DLNA_SSDP_PORT")
            .ok()
            .and_then(|v| v.trim().parse::<u16>().ok())
            .unwrap_or(ssdp::SSDP_PORT);

        let (ssdp_tx, ssdp_rx) = tokio::sync::mpsc::channel::<SsdpCommand>(64);
        *crate::lock_or_recover(&self.ssdp_tx, "dlna.ssdp_tx") = Some(ssdp_tx.clone());

        if !ssdp_disabled {
            ssdp::spawn_ssdp_loop(state.clone(), bind, ssdp_port, ssdp_rx);
            let _ = ssdp_tx.try_send(SsdpCommand::ReconcileEnabled);
        } else {
            self.set_ssdp_status(false, Some("disabled by HM_DLNA_SSDP_DISABLE".into()));
        }

        // Watch gateway join/leave events for SSDP alive/byebye announcements.
        {
            let mut dev_rx = state.hub.subscribe_control();
            let ssdp_tx_dev = ssdp_tx.clone();
            tokio::spawn(async move {
                loop {
                    match dev_rx.recv().await {
                        Ok(DeviceEvent::DeviceJoined { device, .. }) => {
                            let _ =
                                ssdp_tx_dev.try_send(SsdpCommand::DeviceJoined(device.stable_id));
                        }
                        Ok(DeviceEvent::DeviceLeft { device }) => {
                            let _ = ssdp_tx_dev.try_send(SsdpCommand::DeviceLeft(device));
                        }
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let _ = ssdp_tx_dev.try_send(SsdpCommand::ReconcileEnabled);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }

        // Watch MusicRuntime state transitions so voice pauses/stops and natural
        // EOF immediately emit GENA LastChange (and trigger SetNextAVTransportURI).
        {
            let state_media = state.clone();
            let mut media_rx = state.music.subscribe_media_events();
            tokio::spawn(async move {
                loop {
                    match media_rx.recv().await {
                        Ok(ev) => {
                            if !state_media
                                .config
                                .dlna()
                                .map(|c| c.enabled)
                                .unwrap_or(false)
                            {
                                continue;
                            }
                            if ev.source == Source::Dlna
                                && ev.kind == MediaStateEventKind::NaturalEnd
                            {
                                state_media
                                    .dlna
                                    .handle_natural_end(&state_media, &ev.device)
                                    .await;
                            } else {
                                state_media
                                    .dlna
                                    .notify_avtransport(&state_media, &ev.device)
                                    .await;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
    }

    async fn handle_natural_end(&self, state: &Arc<AppState>, device: &str) {
        let next = {
            let mut slots = crate::lock_or_recover(&self.slots, "dlna.slots");
            let slot = slots.entry(device.to_string()).or_default();
            if slot.next_uri.is_empty() {
                None
            } else {
                let uri = std::mem::take(&mut slot.next_uri);
                let meta = std::mem::take(&mut slot.next_metadata);
                let title = std::mem::take(&mut slot.next_title);
                let artist = std::mem::take(&mut slot.next_artist);
                let duration = std::mem::take(&mut slot.next_duration);
                slot.current_uri = uri.clone();
                slot.current_metadata = meta;
                slot.current_title = title.clone();
                slot.current_artist = artist.clone();
                slot.current_duration = duration;
                Some((uri, title, artist))
            }
        };
        if let Some((uri, title, artist)) = next {
            let port = self.http_port();
            if let Err((code, msg)) = state
                .music
                .start_dlna(device.to_string(), uri, title, artist, 0, port)
                .await
            {
                tracing::warn!(device, code, msg, "dlna: next-uri auto-advance failed");
                self.notify_avtransport(state, device).await;
            }
        } else {
            self.notify_avtransport(state, device).await;
        }
    }

    pub fn online_renderers(&self, state: &AppState) -> Vec<OnlineRendererInfo> {
        let snap = state.hub.snapshot();
        let meta_map = state.config.device_meta().unwrap_or_default();
        let dlna_cfg = state.config.dlna().unwrap_or_default();
        let prefix = if dlna_cfg.name_prefix.trim().is_empty() {
            state
                .config
                .prompt_preferences()
                .ok()
                .map(|p| p.assistant_name)
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| state.assistant_name.clone())
        } else {
            dlna_cfg.name_prefix.trim().to_string()
        };

        let Some(arr) = snap["devices"].as_array() else {
            return Vec::new();
        };
        let mut out = Vec::new();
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
            let model = d["model"].as_str().unwrap_or("Home Mate Speaker");
            let volume = d["volume"].as_f64().map(|v| v.clamp(0.0, 1.0));
            let label = meta_map
                .get(stable_id)
                .map(|m| {
                    let room = m.room.trim();
                    let name = m.name.trim();
                    if !name.is_empty() {
                        name.to_string()
                    } else if !room.is_empty() {
                        room.to_string()
                    } else {
                        stable_id.to_string()
                    }
                })
                .unwrap_or_else(|| stable_id.to_string());
            let friendly_name = if label.eq_ignore_ascii_case(&prefix) {
                prefix.clone()
            } else {
                format!("{prefix} · {label}")
            };
            out.push(OnlineRendererInfo {
                device_id: stable_id.to_string(),
                friendly_name,
                model_name: format!("Home Mate ({model})"),
                udn: derive_device_udn(stable_id),
                volume,
            });
        }
        out
    }

    pub fn known_renderers_for_byebye(&self, state: &AppState) -> Vec<OnlineRendererInfo> {
        let mut list = self.online_renderers(state);
        let slots = crate::lock_or_recover(&self.slots, "dlna.slots");
        for dev_id in slots.keys() {
            if !list.iter().any(|r| r.device_id == *dev_id) {
                list.push(OnlineRendererInfo {
                    device_id: dev_id.clone(),
                    friendly_name: dev_id.clone(),
                    model_name: "Home Mate".into(),
                    udn: derive_device_udn(dev_id),
                    volume: None,
                });
            }
        }
        list
    }

    pub fn transport_state_for(&self, state: &AppState, device: &str) -> &'static str {
        match state.music.media_progress(device) {
            Some((MediaState::Playing, _, _)) => "PLAYING",
            Some((MediaState::Paused, _, _)) => "PAUSED_PLAYBACK",
            None => "STOPPED",
        }
    }

    pub fn effective_volume_pct(&self, state: &AppState, device: &str) -> (u8, bool) {
        let live_vol = self
            .online_renderers(state)
            .into_iter()
            .find(|r| r.device_id == device)
            .and_then(|r| r.volume);
        let slots = crate::lock_or_recover(&self.slots, "dlna.slots");
        let (muted, vol) = match slots.get(device) {
            Some(slot) if slot.muted => (true, slot.pre_mute_volume.or(live_vol).unwrap_or(0.5)),
            Some(slot) => (false, live_vol.or(slot.pre_mute_volume).unwrap_or(0.5)),
            None => (false, live_vol.unwrap_or(0.5)),
        };
        let pct = (vol * 100.0).round().clamp(0.0, 100.0) as u8;
        (pct, muted)
    }

    pub fn subscribe_gena(
        &self,
        device: &str,
        service: GenaService,
        callback: Option<String>,
        existing_sid: Option<String>,
        requested_timeout_secs: Option<u64>,
    ) -> Result<(String, u64, Option<String>), (axum::http::StatusCode, &'static str)> {
        let timeout_secs = requested_timeout_secs
            .unwrap_or(DEFAULT_GENA_TIMEOUT_SECS)
            .clamp(MIN_GENA_TIMEOUT_SECS, MAX_GENA_TIMEOUT_SECS);
        let expires_at = Instant::now() + Duration::from_secs(timeout_secs);

        let mut slots = crate::lock_or_recover(&self.slots, "dlna.slots");
        let slot = slots.entry(device.to_string()).or_default();
        slot.prune_expired(Instant::now());
        let subs = slot.subs_mut(service);

        if let Some(sid) = existing_sid {
            let Some(sub) = subs.iter_mut().find(|s| s.sid == sid) else {
                return Err((
                    axum::http::StatusCode::PRECONDITION_FAILED,
                    "unknown subscription SID",
                ));
            };
            sub.expires_at = expires_at;
            return Ok((sid, timeout_secs, None));
        }

        let Some(callback_url) = callback else {
            return Err((
                axum::http::StatusCode::PRECONDITION_FAILED,
                "missing CALLBACK header",
            ));
        };
        if subs.len() >= MAX_SUBSCRIBERS_PER_SERVICE {
            subs.remove(0);
        }
        let sid = format!("uuid:{}", generate_random_uuid());
        subs.push(GenaSubscription {
            sid: sid.clone(),
            callback: callback_url.clone(),
            // Reserve SEQ 0 exclusively for the initial NOTIFY sent by
            // `send_initial_gena`, so concurrent state changes never collide on 0.
            seq: 1,
            expires_at,
        });
        Ok((sid, timeout_secs, Some(callback_url)))
    }

    pub fn unsubscribe_gena(&self, device: &str, service: GenaService, sid: &str) -> bool {
        let mut slots = crate::lock_or_recover(&self.slots, "dlna.slots");
        let Some(slot) = slots.get_mut(device) else {
            return false;
        };
        let subs = slot.subs_mut(service);
        let before = subs.len();
        subs.retain(|s| s.sid != sid);
        subs.len() < before
    }

    pub async fn notify_avtransport(&self, state: &AppState, device: &str) {
        let transport_state = self.transport_state_for(state, device);
        let (xml_body, targets) = {
            let mut slots = crate::lock_or_recover(&self.slots, "dlna.slots");
            let slot = slots.entry(device.to_string()).or_default();
            slot.prune_expired(Instant::now());
            if slot.avt_subs.is_empty() {
                return;
            }
            let duration = if slot.current_duration.is_empty() {
                "00:00:00"
            } else {
                slot.current_duration.as_str()
            };
            let body = xml::avtransport_last_change_xml(
                transport_state,
                &slot.current_uri,
                &slot.current_metadata,
                duration,
                &slot.next_uri,
                &slot.next_metadata,
            );
            let targets: Vec<(String, String, u32)> = slot
                .avt_subs
                .iter_mut()
                .map(|s| {
                    let seq = s.seq;
                    s.seq = s.seq.wrapping_add(1).max(1);
                    (s.sid.clone(), s.callback.clone(), seq)
                })
                .collect();
            (body, targets)
        };
        self.dispatch_gena_notifications(device, GenaService::AvTransport, xml_body, targets)
            .await;
    }

    pub async fn notify_rendering_control(&self, state: &AppState, device: &str) {
        let (vol_pct, muted) = self.effective_volume_pct(state, device);
        let (xml_body, targets) = {
            let mut slots = crate::lock_or_recover(&self.slots, "dlna.slots");
            let slot = slots.entry(device.to_string()).or_default();
            slot.prune_expired(Instant::now());
            if slot.rcs_subs.is_empty() {
                return;
            }
            let body = xml::rendering_control_last_change_xml(vol_pct, muted);
            let targets: Vec<(String, String, u32)> = slot
                .rcs_subs
                .iter_mut()
                .map(|s| {
                    let seq = s.seq;
                    s.seq = s.seq.wrapping_add(1).max(1);
                    (s.sid.clone(), s.callback.clone(), seq)
                })
                .collect();
            (body, targets)
        };
        self.dispatch_gena_notifications(device, GenaService::RenderingControl, xml_body, targets)
            .await;
    }

    pub async fn send_initial_gena(
        &self,
        state: &AppState,
        device: &str,
        service: GenaService,
        sid: String,
        callback: String,
    ) {
        let xml_body = match service {
            GenaService::AvTransport => {
                let transport_state = self.transport_state_for(state, device);
                let slots = crate::lock_or_recover(&self.slots, "dlna.slots");
                let slot = slots.get(device);
                let (uri, meta, dur, next_uri, next_meta) = slot
                    .map(|s| {
                        (
                            s.current_uri.as_str(),
                            s.current_metadata.as_str(),
                            if s.current_duration.is_empty() {
                                "00:00:00"
                            } else {
                                s.current_duration.as_str()
                            },
                            s.next_uri.as_str(),
                            s.next_metadata.as_str(),
                        )
                    })
                    .unwrap_or(("", "", "00:00:00", "", ""));
                xml::avtransport_last_change_xml(
                    transport_state,
                    uri,
                    meta,
                    dur,
                    next_uri,
                    next_meta,
                )
            }
            GenaService::RenderingControl => {
                let (vol_pct, muted) = self.effective_volume_pct(state, device);
                xml::rendering_control_last_change_xml(vol_pct, muted)
            }
            GenaService::ConnectionManager => format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
  <e:property><SourceProtocolInfo></SourceProtocolInfo></e:property>
  <e:property><SinkProtocolInfo>{}</SinkProtocolInfo></e:property>
  <e:property><CurrentConnectionIDs>0</CurrentConnectionIDs></e:property>
</e:propertyset>"#,
                xml::xml_escape(xml::SINK_PROTOCOL_INFO)
            ),
        };
        self.dispatch_gena_notifications(device, service, xml_body, vec![(sid, callback, 0)])
            .await;
    }

    async fn dispatch_gena_notifications(
        &self,
        device: &str,
        service: GenaService,
        xml_body: String,
        targets: Vec<(String, String, u32)>,
    ) {
        let Ok(notify_method) = reqwest::Method::from_bytes(b"NOTIFY") else {
            return;
        };
        let mut dead_sids = Vec::new();
        for (sid, callback, seq) in targets {
            let res = self
                .gena_client
                .request(notify_method.clone(), &callback)
                .header(reqwest::header::CONTENT_TYPE, "text/xml; charset=\"utf-8\"")
                .header("NT", "upnp:event")
                .header("NTS", "upnp:propchange")
                .header("SID", &sid)
                .header("SEQ", seq.to_string())
                .body(xml_body.clone())
                .send()
                .await;
            if let Err(e) = res {
                tracing::debug!(device, sid, callback, error = %e, "dlna: GENA NOTIFY failed");
                dead_sids.push(sid);
            }
        }
        if !dead_sids.is_empty() {
            let mut slots = crate::lock_or_recover(&self.slots, "dlna.slots");
            if let Some(slot) = slots.get_mut(device) {
                slot.subs_mut(service)
                    .retain(|s| !dead_sids.contains(&s.sid));
            }
        }
    }

    pub fn runtime_snapshot(&self, state: &AppState) -> Value {
        let enabled = state.config.dlna().map(|c| c.enabled).unwrap_or(false);
        let http_port = self.http_port();
        let ssdp_bound = self.ssdp_bound.load(Ordering::Relaxed);
        let ssdp_error = crate::lock_or_recover(&self.ssdp_error, "dlna.ssdp_error").clone();
        let now = Instant::now();
        let advertise_ip = ssdp::resolve_advertise_ipv4(None, IpAddr::V4(Ipv4Addr::UNSPECIFIED));

        let renderers: Vec<Value> = self
            .online_renderers(state)
            .into_iter()
            .map(|r| {
                let transport_state = self.transport_state_for(state, &r.device_id);
                let (vol_pct, muted) = self.effective_volume_pct(state, &r.device_id);
                let (current_uri, current_title, subs) = {
                    let slots = crate::lock_or_recover(&self.slots, "dlna.slots");
                    slots
                        .get(&r.device_id)
                        .map(|s| {
                            (
                                s.current_uri.clone(),
                                s.current_title.clone(),
                                s.subscriber_count(now),
                            )
                        })
                        .unwrap_or_default()
                };
                json!({
                    "device_id": r.device_id,
                    "friendly_name": r.friendly_name,
                    "udn": r.udn,
                    "transport_state": transport_state,
                    "current_title": current_title,
                    "current_uri": current_uri,
                    "volume_pct": vol_pct,
                    "muted": muted,
                    "subscribers": subs,
                    "description_url": device_description_url(advertise_ip, http_port, &r.device_id),
                })
            })
            .collect();

        json!({
            "running": enabled,
            "ssdp_bound": ssdp_bound,
            "ssdp_error": ssdp_error,
            "http_port": http_port,
            "renderers": renderers,
        })
    }
}

/// Deterministic UUID (RFC 4122 v5-like layout) derived from `stable_id` so
/// Music Assistant preserves device identity across core restarts.
pub fn derive_device_udn(stable_id: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"home-mate:dlna:v1:");
    h.update(stable_id.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&h.finalize()[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

fn generate_random_uuid() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_err() {
        let now = crate::id::now_ms().to_le_bytes();
        bytes[..8].copy_from_slice(&now);
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

pub fn device_description_url(ip: Ipv4Addr, http_port: u16, device_id: &str) -> String {
    format!("http://{ip}:{http_port}/dlna/{device_id}/device.xml")
}

/// Validate a DLNA audio stream URI against SSRF rules:
/// - Must be `http://` or `https://` without embedded userinfo.
/// - Blocks link-local (`169.254.0.0/16`, `fe80::/10`), cloud metadata,
///   multicast/unspecified, and loopback (unless `allow_loopback` is true).
/// - Always blocks `hm-core`'s own loopback HTTP port so a LAN peer cannot
///   trigger authenticated loopback requests against `/api/v0/*`.
pub fn validate_dlna_url(
    raw: &str,
    allow_loopback: bool,
    core_http_port: u16,
) -> Result<reqwest::Url, String> {
    let url = validate_outbound_url(raw, OutboundPolicy::PublicOrLan { allow_loopback })
        .map_err(|e| e.to_string())?;
    reject_self_core_loopback(&url, core_http_port)?;
    Ok(url)
}

/// Validate a UPnP GENA `CALLBACK` URL: strictly LAN/private (or loopback in
/// tests) HTTP/HTTPS, never public internet hosts and never `hm-core`'s own
/// loopback HTTP port.
pub fn validate_gena_callback_url(
    raw: &str,
    allow_loopback: bool,
    core_http_port: u16,
) -> Result<reqwest::Url, String> {
    let url = validate_outbound_url(
        raw,
        OutboundPolicy::Lan {
            reject_public_ip_literals: true,
            allow_loopback,
        },
    )
    .map_err(|e| e.to_string())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("GENA callback URL must not contain userinfo".into());
    }
    reject_self_core_loopback(&url, core_http_port)?;
    Ok(url)
}

fn reject_self_core_loopback(url: &reqwest::Url, core_http_port: u16) -> Result<(), String> {
    let port = url.port_or_known_default().unwrap_or(80);
    if port != core_http_port {
        return Ok(());
    }
    let host = url
        .host_str()
        .unwrap_or("")
        .trim_matches(['[', ']'])
        .trim_end_matches('.');
    let host_lower = host.to_ascii_lowercase();
    let is_loopback_host = host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host.parse::<IpAddr>().is_ok_and(crate::net::is_loopback_ip);
    if is_loopback_host {
        return Err("URL must not target hm-core's own loopback port".into());
    }
    Ok(())
}
