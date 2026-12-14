//! UPnP / DLNA HTTP endpoints mounted under `/dlna/{device}/...`.
//!
//! Security boundary:
//! - Returns `404 Not Found` whenever `dlna.enabled == false` (the default).
//! - Rejects any non-loopback, non-private-LAN, non-IPv6-ULA peer with `403`.
//! - Only serves currently online gateways registered in `DeviceHub`.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, Extension, Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::Router;

use crate::api::AppState;

use super::xml::{
    self, extract_tag, format_upnp_time, parse_didl_metadata, parse_upnp_time_ms, soap_fault,
    soap_response, xml_escape, AVTRANSPORT_SCPD_XML, CONNECTION_MANAGER_SCPD_XML,
    RENDERING_CONTROL_SCPD_XML, SINK_PROTOCOL_INFO,
};
use super::{GenaService, OnlineRendererInfo};

const SERVER_HEADER: &str = "HomeMate/1.0 UPnP/1.0 HomeMate-DLNA/1.0";
const MAX_SOAP_BODY_BYTES: usize = 64 * 1024;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/dlna/{device}/device.xml", get(device_xml))
        .route("/dlna/{device}/avtransport/scpd.xml", get(avt_scpd))
        .route("/dlna/{device}/rendering/scpd.xml", get(rcs_scpd))
        .route("/dlna/{device}/connmgr/scpd.xml", get(cm_scpd))
        .route("/dlna/{device}/avtransport/control", post(avt_control))
        .route("/dlna/{device}/rendering/control", post(rcs_control))
        .route("/dlna/{device}/connmgr/control", post(cm_control))
        .route("/dlna/{device}/avtransport/event", any(avt_event))
        .route("/dlna/{device}/rendering/event", any(rcs_event))
        .route("/dlna/{device}/connmgr/event", any(cm_event))
}

pub(super) fn check_dlna_access(
    state: &AppState,
    peer: Option<SocketAddr>,
    device: &str,
) -> Result<OnlineRendererInfo, Response> {
    if !state.config.dlna().map(|c| c.enabled).unwrap_or(false) {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    if let Some(addr) = peer {
        let ip = addr.ip();
        let allowed = crate::net::is_loopback_ip(ip)
            || crate::net::is_private_lan_ip(ip)
            || crate::net::is_ipv6_ula(ip);
        if !allowed {
            return Err(StatusCode::FORBIDDEN.into_response());
        }
    }
    state
        .dlna
        .online_renderers(state)
        .into_iter()
        .find(|r| r.device_id == device)
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())
}

fn xml_ok(body: String) -> Response {
    (
        StatusCode::OK,
        [
            ("content-type", "text/xml; charset=\"utf-8\""),
            ("server", SERVER_HEADER),
            ("ext", ""),
        ],
        body,
    )
        .into_response()
}

fn soap_err(code: u16, desc: &str) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        [
            ("content-type", "text/xml; charset=\"utf-8\""),
            ("server", SERVER_HEADER),
            ("ext", ""),
        ],
        soap_fault(code, desc),
    )
        .into_response()
}

async fn device_xml(
    State(state): State<Arc<AppState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(device): Path<String>,
) -> Response {
    let info = match check_dlna_access(&state, peer.map(|c| c.0 .0), &device) {
        Ok(i) => i,
        Err(resp) => return resp,
    };
    let base_path = format!("/dlna/{}", info.device_id);
    xml_ok(xml::device_description_xml(
        &info.udn,
        &info.friendly_name,
        &info.model_name,
        &info.device_id,
        &base_path,
    ))
}

async fn avt_scpd(
    State(state): State<Arc<AppState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(device): Path<String>,
) -> Response {
    if let Err(resp) = check_dlna_access(&state, peer.map(|c| c.0 .0), &device) {
        return resp;
    }
    xml_ok(AVTRANSPORT_SCPD_XML.to_string())
}

async fn rcs_scpd(
    State(state): State<Arc<AppState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(device): Path<String>,
) -> Response {
    if let Err(resp) = check_dlna_access(&state, peer.map(|c| c.0 .0), &device) {
        return resp;
    }
    xml_ok(RENDERING_CONTROL_SCPD_XML.to_string())
}

async fn cm_scpd(
    State(state): State<Arc<AppState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(device): Path<String>,
) -> Response {
    if let Err(resp) = check_dlna_access(&state, peer.map(|c| c.0 .0), &device) {
        return resp;
    }
    xml_ok(CONNECTION_MANAGER_SCPD_XML.to_string())
}

fn parse_soap_action(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get("soapaction")?.to_str().ok()?;
    let trimmed = raw.trim().trim_matches('"');
    let (_, action) = trimmed.rsplit_once('#')?;
    Some(action.trim().to_string())
}

async fn avt_control(
    State(state): State<Arc<AppState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(device): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_dlna_access(&state, peer.map(|c| c.0 .0), &device) {
        return resp;
    }
    if body.len() > MAX_SOAP_BODY_BYTES {
        return soap_err(501, "SOAP payload too large");
    }
    let Some(action) = parse_soap_action(&headers) else {
        return soap_err(401, "Missing SOAPACTION header");
    };
    let xml_body = String::from_utf8_lossy(&body);
    let svc = super::ssdp::NT_AV_TRANSPORT;

    match action.as_str() {
        "SetAVTransportURI" => {
            let uri = extract_tag(&xml_body, "CurrentURI")
                .unwrap_or_default()
                .trim()
                .to_string();
            let metadata = extract_tag(&xml_body, "CurrentURIMetaData").unwrap_or_default();
            if !uri.is_empty() {
                let allow_loopback = state.store.allows_loopback_public();
                if let Err(e) = super::validate_dlna_url(&uri, allow_loopback, state.dlna.http_port())
                {
                    tracing::warn!(device, uri, error = %e, "dlna: rejected SetAVTransportURI");
                    return soap_err(716, "Resource not found or forbidden URL");
                }
            }
            // Stop any active playback before loading the new URI so the next
            // `Play` starts the new track cleanly.
            let _ = state.music.stop_now(&device, "dlna_set_uri");
            let parsed = parse_didl_metadata(&metadata);
            {
                let mut slots = crate::lock_or_recover(&state.dlna.slots, "dlna.slots");
                let slot = slots.entry(device.clone()).or_default();
                slot.current_uri = uri;
                slot.current_metadata = metadata;
                slot.current_title = parsed.title;
                slot.current_artist = parsed.artist;
                slot.current_duration = parsed.duration;
                slot.next_uri.clear();
                slot.next_metadata.clear();
                slot.next_title.clear();
                slot.next_artist.clear();
                slot.next_duration.clear();
            }
            state.dlna.notify_avtransport(&state, &device).await;
            xml_ok(soap_response(svc, "SetAVTransportURI", ""))
        }
        "SetNextAVTransportURI" => {
            let uri = extract_tag(&xml_body, "NextURI")
                .unwrap_or_default()
                .trim()
                .to_string();
            let metadata = extract_tag(&xml_body, "NextURIMetaData").unwrap_or_default();
            if !uri.is_empty() {
                let allow_loopback = state.store.allows_loopback_public();
                if let Err(e) = super::validate_dlna_url(&uri, allow_loopback, state.dlna.http_port())
                {
                    tracing::warn!(device, uri, error = %e, "dlna: rejected SetNextAVTransportURI");
                    return soap_err(716, "Resource not found or forbidden URL");
                }
            }
            let parsed = parse_didl_metadata(&metadata);
            {
                let mut slots = crate::lock_or_recover(&state.dlna.slots, "dlna.slots");
                let slot = slots.entry(device.clone()).or_default();
                slot.next_uri = uri;
                slot.next_metadata = metadata;
                slot.next_title = parsed.title;
                slot.next_artist = parsed.artist;
                slot.next_duration = parsed.duration;
            }
            state.dlna.notify_avtransport(&state, &device).await;
            xml_ok(soap_response(svc, "SetNextAVTransportURI", ""))
        }
        "Play" => {
            // If currently paused on this device with the same DLNA URI, resume.
            let (uri, title, artist) = {
                let slots = crate::lock_or_recover(&state.dlna.slots, "dlna.slots");
                slots
                    .get(&device)
                    .map(|s| {
                        (
                            s.current_uri.clone(),
                            s.current_title.clone(),
                            s.current_artist.clone(),
                        )
                    })
                    .unwrap_or_default()
            };
            if let Some((crate::tool::music::MediaState::Paused, _, track)) =
                state.music.media_progress(&device)
            {
                if track.source == crate::tool::music::Source::Dlna
                    && (uri.is_empty() || track.id == uri)
                {
                    match state.music.control(&device, "resume", Some("media")).await {
                        Ok(_) => {
                            state.dlna.notify_avtransport(&state, &device).await;
                            return xml_ok(soap_response(svc, "Play", ""));
                        }
                        Err(e) => {
                            tracing::warn!(device, error = %e, "dlna: resume failed, falling back to fresh play");
                        }
                    }
                }
            }
            if uri.is_empty() {
                return soap_err(701, "Transition not available (no URI set)");
            }
            let port = state.dlna.http_port();
            match state
                .music
                .start_dlna(device.clone(), uri, title, artist, 0, port)
                .await
            {
                Ok(_) => {
                    state.dlna.notify_avtransport(&state, &device).await;
                    xml_ok(soap_response(svc, "Play", ""))
                }
                Err((code, msg)) => {
                    tracing::warn!(device, code, msg, "dlna: Play failed");
                    soap_err(701, &format!("Play failed: {msg}"))
                }
            }
        }
        "Pause" => {
            let _ = state.music.pause_now(&device, "dlna_pause");
            state.dlna.notify_avtransport(&state, &device).await;
            xml_ok(soap_response(svc, "Pause", ""))
        }
        "Stop" => {
            let _ = state.music.stop_now(&device, "dlna_stop");
            {
                let mut slots = crate::lock_or_recover(&state.dlna.slots, "dlna.slots");
                if let Some(slot) = slots.get_mut(&device) {
                    slot.next_uri.clear();
                    slot.next_metadata.clear();
                    slot.next_title.clear();
                    slot.next_artist.clear();
                    slot.next_duration.clear();
                }
            }
            state.dlna.notify_avtransport(&state, &device).await;
            xml_ok(soap_response(svc, "Stop", ""))
        }
        "Seek" => {
            let unit = extract_tag(&xml_body, "Unit").unwrap_or_default();
            let target = extract_tag(&xml_body, "Target").unwrap_or_default();
            if !unit.eq_ignore_ascii_case("REL_TIME") && !unit.eq_ignore_ascii_case("ABS_TIME") {
                return soap_err(710, "Seek mode not supported");
            }
            let Some(target_ms) = parse_upnp_time_ms(&target) else {
                return soap_err(711, "Illegal seek target");
            };
            let (uri, title, artist) = {
                let slots = crate::lock_or_recover(&state.dlna.slots, "dlna.slots");
                slots
                    .get(&device)
                    .map(|s| {
                        (
                            s.current_uri.clone(),
                            s.current_title.clone(),
                            s.current_artist.clone(),
                        )
                    })
                    .unwrap_or_default()
            };
            if uri.is_empty() {
                return soap_err(701, "No media loaded");
            }
            let port = state.dlna.http_port();
            match state
                .music
                .start_dlna(device.clone(), uri, title, artist, target_ms, port)
                .await
            {
                Ok(_) => {
                    state.dlna.notify_avtransport(&state, &device).await;
                    xml_ok(soap_response(svc, "Seek", ""))
                }
                Err((_, msg)) => soap_err(711, &format!("Seek failed: {msg}")),
            }
        }
        "GetTransportInfo" => {
            let transport_state = state.dlna.transport_state_for(&state, &device);
            let fields = format!(
                "<CurrentTransportState>{transport_state}</CurrentTransportState>\
                 <CurrentTransportStatus>OK</CurrentTransportStatus>\
                 <CurrentSpeed>1</CurrentSpeed>"
            );
            xml_ok(soap_response(svc, "GetTransportInfo", &fields))
        }
        "GetPositionInfo" => {
            let progress_ms = state
                .music
                .media_progress(&device)
                .map(|(_, ms, _)| ms)
                .unwrap_or(0);
            let (uri, meta, duration) = {
                let slots = crate::lock_or_recover(&state.dlna.slots, "dlna.slots");
                slots
                    .get(&device)
                    .map(|s| {
                        let dur = if s.current_duration.is_empty() {
                            "00:00:00".to_string()
                        } else {
                            s.current_duration.clone()
                        };
                        (s.current_uri.clone(), s.current_metadata.clone(), dur)
                    })
                    .unwrap_or_else(|| (String::new(), String::new(), "00:00:00".to_string()))
            };
            let rel = format_upnp_time(progress_ms);
            let track_num = if uri.is_empty() { 0 } else { 1 };
            let fields = format!(
                "<Track>{track_num}</Track>\
                 <TrackDuration>{}</TrackDuration>\
                 <TrackMetaData>{}</TrackMetaData>\
                 <TrackURI>{}</TrackURI>\
                 <RelTime>{rel}</RelTime>\
                 <AbsTime>{rel}</AbsTime>\
                 <RelCount>2147483647</RelCount>\
                 <AbsCount>2147483647</AbsCount>",
                xml_escape(&duration),
                xml_escape(&meta),
                xml_escape(&uri),
            );
            xml_ok(soap_response(svc, "GetPositionInfo", &fields))
        }
        "GetMediaInfo" => {
            let (uri, meta, dur, next_uri, next_meta) = {
                let slots = crate::lock_or_recover(&state.dlna.slots, "dlna.slots");
                slots
                    .get(&device)
                    .map(|s| {
                        let dur = if s.current_duration.is_empty() {
                            "00:00:00".to_string()
                        } else {
                            s.current_duration.clone()
                        };
                        (
                            s.current_uri.clone(),
                            s.current_metadata.clone(),
                            dur,
                            s.next_uri.clone(),
                            s.next_metadata.clone(),
                        )
                    })
                    .unwrap_or_else(|| {
                        (
                            String::new(),
                            String::new(),
                            "00:00:00".to_string(),
                            String::new(),
                            String::new(),
                        )
                    })
            };
            let nr_tracks = if uri.is_empty() { 0 } else { 1 };
            let fields = format!(
                "<NrTracks>{nr_tracks}</NrTracks>\
                 <MediaDuration>{}</MediaDuration>\
                 <CurrentURI>{}</CurrentURI>\
                 <CurrentURIMetaData>{}</CurrentURIMetaData>\
                 <NextURI>{}</NextURI>\
                 <NextURIMetaData>{}</NextURIMetaData>\
                 <PlayMedium>NETWORK</PlayMedium>\
                 <RecordMedium>NOT_IMPLEMENTED</RecordMedium>\
                 <WriteStatus>NOT_IMPLEMENTED</WriteStatus>",
                xml_escape(&dur),
                xml_escape(&uri),
                xml_escape(&meta),
                xml_escape(&next_uri),
                xml_escape(&next_meta),
            );
            xml_ok(soap_response(svc, "GetMediaInfo", &fields))
        }
        "GetDeviceCapabilities" => xml_ok(soap_response(
            svc,
            "GetDeviceCapabilities",
            "<PlayMedia>NETWORK</PlayMedia><RecMedia>NOT_IMPLEMENTED</RecMedia><RecQualityModes>NOT_IMPLEMENTED</RecQualityModes>",
        )),
        "GetTransportSettings" => xml_ok(soap_response(
            svc,
            "GetTransportSettings",
            "<PlayMode>NORMAL</PlayMode><RecQualityMode>NOT_IMPLEMENTED</RecQualityMode>",
        )),
        "GetCurrentTransportActions" => xml_ok(soap_response(
            svc,
            "GetCurrentTransportActions",
            "<Actions>Play,Stop,Pause,Seek</Actions>",
        )),
        _ => soap_err(401, &format!("Invalid Action: {action}")),
    }
}

async fn rcs_control(
    State(state): State<Arc<AppState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(device): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_dlna_access(&state, peer.map(|c| c.0 .0), &device) {
        return resp;
    }
    if body.len() > MAX_SOAP_BODY_BYTES {
        return soap_err(501, "SOAP payload too large");
    }
    let Some(action) = parse_soap_action(&headers) else {
        return soap_err(401, "Missing SOAPACTION header");
    };
    let xml_body = String::from_utf8_lossy(&body);
    let svc = super::ssdp::NT_RENDERING_CONTROL;

    match action.as_str() {
        "ListPresets" => xml_ok(soap_response(
            svc,
            "ListPresets",
            "<CurrentPresetNameList>FactoryDefaults</CurrentPresetNameList>",
        )),
        "SelectPreset" => xml_ok(soap_response(svc, "SelectPreset", "")),
        "GetVolume" => {
            let (vol_pct, _) = state.dlna.effective_volume_pct(&state, &device);
            xml_ok(soap_response(
                svc,
                "GetVolume",
                &format!("<CurrentVolume>{vol_pct}</CurrentVolume>"),
            ))
        }
        "SetVolume" => {
            let raw = extract_tag(&xml_body, "DesiredVolume").unwrap_or_default();
            let Ok(pct) = raw.trim().parse::<u16>() else {
                return soap_err(402, "Invalid DesiredVolume");
            };
            let clamped = (pct.min(100) as f64) / 100.0;
            match state.voice.set_volume(&device, clamped) {
                Ok(applied) => {
                    let actual = applied["value"].as_f64().unwrap_or(clamped);
                    {
                        let mut slots = crate::lock_or_recover(&state.dlna.slots, "dlna.slots");
                        let slot = slots.entry(device.clone()).or_default();
                        slot.muted = false;
                        slot.pre_mute_volume = Some(actual);
                    }
                    state.dlna.notify_rendering_control(&state, &device).await;
                    xml_ok(soap_response(svc, "SetVolume", ""))
                }
                Err(e) => soap_err(501, &format!("SetVolume failed: {e}")),
            }
        }
        "GetMute" => {
            let (_, muted) = state.dlna.effective_volume_pct(&state, &device);
            let m = if muted { 1 } else { 0 };
            xml_ok(soap_response(
                svc,
                "GetMute",
                &format!("<CurrentMute>{m}</CurrentMute>"),
            ))
        }
        "SetMute" => {
            let raw = extract_tag(&xml_body, "DesiredMute")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let desired_mute = match raw.as_str() {
                "1" | "true" | "yes" => true,
                "0" | "false" | "no" => false,
                _ => return soap_err(402, "Invalid DesiredMute"),
            };
            let (target_vol, next_pre_mute) = {
                let current_vol = state
                    .dlna
                    .online_renderers(&state)
                    .into_iter()
                    .find(|r| r.device_id == device)
                    .and_then(|r| r.volume)
                    .unwrap_or(0.5);
                let slots = crate::lock_or_recover(&state.dlna.slots, "dlna.slots");
                let existing = slots.get(&device);
                if desired_mute {
                    let saved = existing
                        .filter(|s| s.muted)
                        .and_then(|s| s.pre_mute_volume)
                        .unwrap_or(current_vol);
                    (0.0, Some(saved))
                } else {
                    let restored = existing
                        .and_then(|s| s.pre_mute_volume)
                        .unwrap_or(current_vol.max(0.3));
                    (restored, Some(restored))
                }
            };
            if let Err(e) = state.voice.set_volume(&device, target_vol) {
                return soap_err(501, &format!("SetMute failed: {e}"));
            }
            {
                let mut slots = crate::lock_or_recover(&state.dlna.slots, "dlna.slots");
                let slot = slots.entry(device.clone()).or_default();
                slot.muted = desired_mute;
                slot.pre_mute_volume = next_pre_mute;
            }
            state.dlna.notify_rendering_control(&state, &device).await;
            xml_ok(soap_response(svc, "SetMute", ""))
        }
        _ => soap_err(401, &format!("Invalid Action: {action}")),
    }
}

async fn cm_control(
    State(state): State<Arc<AppState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(device): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_dlna_access(&state, peer.map(|c| c.0 .0), &device) {
        return resp;
    }
    if body.len() > MAX_SOAP_BODY_BYTES {
        return soap_err(501, "SOAP payload too large");
    }
    let Some(action) = parse_soap_action(&headers) else {
        return soap_err(401, "Missing SOAPACTION header");
    };
    let svc = super::ssdp::NT_CONNECTION_MANAGER;

    match action.as_str() {
        "GetProtocolInfo" => xml_ok(soap_response(
            svc,
            "GetProtocolInfo",
            &format!(
                "<Source></Source><Sink>{}</Sink>",
                xml_escape(SINK_PROTOCOL_INFO)
            ),
        )),
        "GetCurrentConnectionIDs" => xml_ok(soap_response(
            svc,
            "GetCurrentConnectionIDs",
            "<ConnectionIDs>0</ConnectionIDs>",
        )),
        "GetCurrentConnectionInfo" => xml_ok(soap_response(
            svc,
            "GetCurrentConnectionInfo",
            "<RcsID>0</RcsID><AVTransportID>0</AVTransportID><ProtocolInfo></ProtocolInfo><PeerConnectionManager></PeerConnectionManager><PeerConnectionID>-1</PeerConnectionID><Direction>Input</Direction><Status>OK</Status>",
        )),
        _ => soap_err(401, &format!("Invalid Action: {action}")),
    }
}

async fn avt_event(
    State(state): State<Arc<AppState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(device): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    handle_gena_event(
        state,
        peer.map(|c| c.0 .0),
        device,
        method,
        headers,
        GenaService::AvTransport,
    )
    .await
}

async fn rcs_event(
    State(state): State<Arc<AppState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(device): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    handle_gena_event(
        state,
        peer.map(|c| c.0 .0),
        device,
        method,
        headers,
        GenaService::RenderingControl,
    )
    .await
}

async fn cm_event(
    State(state): State<Arc<AppState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(device): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    handle_gena_event(
        state,
        peer.map(|c| c.0 .0),
        device,
        method,
        headers,
        GenaService::ConnectionManager,
    )
    .await
}

fn parse_gena_callback(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get("callback")?.to_str().ok()?;
    let start = raw.find('<')? + 1;
    let end = raw[start..].find('>')? + start;
    let url = raw[start..end].trim();
    (!url.is_empty()).then(|| url.to_string())
}

fn parse_gena_timeout(headers: &HeaderMap) -> Option<u64> {
    let raw = headers.get("timeout")?.to_str().ok()?.trim();
    let lower = raw.to_ascii_lowercase();
    let val = lower.strip_prefix("second-")?;
    val.parse::<u64>().ok()
}

async fn handle_gena_event(
    state: Arc<AppState>,
    peer: Option<SocketAddr>,
    device: String,
    method: Method,
    headers: HeaderMap,
    service: GenaService,
) -> Response {
    if let Err(resp) = check_dlna_access(&state, peer, &device) {
        return resp;
    }
    match method.as_str() {
        "SUBSCRIBE" => {
            let sid = headers
                .get("sid")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let callback = if sid.is_none() {
                let Some(cb) = parse_gena_callback(&headers) else {
                    return StatusCode::PRECONDITION_FAILED.into_response();
                };
                let allow_loopback = state.store.allows_loopback_public();
                if let Err(e) =
                    super::validate_gena_callback_url(&cb, allow_loopback, state.dlna.http_port())
                {
                    tracing::warn!(device, callback = cb, error = %e, "dlna: rejected GENA CALLBACK");
                    return StatusCode::PRECONDITION_FAILED.into_response();
                }
                Some(cb)
            } else {
                None
            };
            let timeout_req = parse_gena_timeout(&headers);
            match state
                .dlna
                .subscribe_gena(&device, service, callback, sid, timeout_req)
            {
                Ok((sid_out, timeout_secs, initial_cb)) => {
                    if let Some(cb) = initial_cb {
                        let st = state.clone();
                        let dev = device.clone();
                        let sid_spawn = sid_out.clone();
                        tokio::spawn(async move {
                            st.dlna
                                .send_initial_gena(&st, &dev, service, sid_spawn, cb)
                                .await;
                        });
                    }
                    (
                        StatusCode::OK,
                        [
                            ("sid", sid_out),
                            ("timeout", format!("Second-{timeout_secs}")),
                            ("server", SERVER_HEADER.to_string()),
                        ],
                        "",
                    )
                        .into_response()
                }
                Err((status, _)) => status.into_response(),
            }
        }
        "UNSUBSCRIBE" => {
            let Some(sid) = headers
                .get("sid")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            else {
                return StatusCode::PRECONDITION_FAILED.into_response();
            };
            if state.dlna.unsubscribe_gena(&device, service, sid) {
                StatusCode::OK.into_response()
            } else {
                StatusCode::PRECONDITION_FAILED.into_response()
            }
        }
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
}
