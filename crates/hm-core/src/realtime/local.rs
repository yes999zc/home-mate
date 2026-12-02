//! Local self-hosted S2S realtime adapter (e.g. Mac Studio running MiniCPM-o 4.5
//! or Haru-4B behind a thin WebSocket bridge).
//!
//! Speaks the exact same JSON event wire dialect as `volc.rs` so swapping
//! between cloud Doubao Seeduplex 3.0 and local Mac Studio S2S requires zero
//! changes on speaker gateways or `hm-core`'s cerebellum bridge.

use super::{
    volc::{build_session_create_payload, build_tool_result_payload, parse_server_event},
    RealtimeCommand, RealtimeEvent, RealtimeSessionParams, S2S_FRAME_BYTES, S2S_FRAME_SAMPLES,
    S2S_INPUT_SAMPLE_RATE, S2S_OUTPUT_SAMPLE_RATE,
};
use crate::config::RealtimeConfig;
use base64::Engine;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

/// Maximum buffered upstream audio (240 ms @ 16 kHz = 3840 samples) before dropping oldest samples.
const MAX_UPSTREAM_SAMPLES: usize = S2S_INPUT_SAMPLE_RATE as usize * 240 / 1000;

fn build_local_ws_request(
    endpoint: &str,
    api_key: Option<&str>,
) -> Result<tokio_tungstenite::tungstenite::http::Request<()>, String> {
    let mut req = endpoint
        .into_client_request()
        .map_err(|e| format!("invalid local realtime endpoint: {e}"))?;
    if let Some(key) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
        let auth = HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| "invalid characters in local realtime api key".to_string())?;
        req.headers_mut().insert("Authorization", auth);
    }
    Ok(req)
}

pub async fn run_session(
    params: RealtimeSessionParams,
    mut cmd_rx: mpsc::Receiver<RealtimeCommand>,
    evt_tx: mpsc::Sender<RealtimeEvent>,
) {
    let endpoint = params.config.effective_endpoint();
    if endpoint.is_empty() {
        let _ = evt_tx
            .send(RealtimeEvent::Error {
                code: "missing_endpoint".into(),
                message: "local realtime endpoint is empty".into(),
            })
            .await;
        let _ = evt_tx
            .send(RealtimeEvent::Closed {
                reason: "missing_endpoint".into(),
            })
            .await;
        return;
    }

    let req = match build_local_ws_request(&endpoint, params.api_key.as_deref()) {
        Ok(r) => r,
        Err(msg) => {
            let _ = evt_tx
                .send(RealtimeEvent::Error {
                    code: "bad_endpoint".into(),
                    message: msg,
                })
                .await;
            let _ = evt_tx
                .send(RealtimeEvent::Closed {
                    reason: "bad_endpoint".into(),
                })
                .await;
            return;
        }
    };

    let ws_stream = match tokio::time::timeout(
        Duration::from_secs(10),
        tokio_tungstenite::connect_async(req),
    )
    .await
    {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(e)) => {
            let _ = evt_tx
                .send(RealtimeEvent::Error {
                    code: "connect_failed".into(),
                    message: format!("local realtime connect failed: {e}"),
                })
                .await;
            let _ = evt_tx
                .send(RealtimeEvent::Closed {
                    reason: "connect_failed".into(),
                })
                .await;
            return;
        }
        Err(_) => {
            let _ = evt_tx
                .send(RealtimeEvent::Error {
                    code: "connect_timeout".into(),
                    message: "local realtime connect timed out (10s)".into(),
                })
                .await;
            let _ = evt_tx
                .send(RealtimeEvent::Closed {
                    reason: "connect_timeout".into(),
                })
                .await;
            return;
        }
    };

    let (mut ws_tx, mut ws_rx) = ws_stream.split();
    let create_payload = build_session_create_payload(&params);
    if let Err(e) = ws_tx
        .send(Message::Text(create_payload.to_string().into()))
        .await
    {
        let _ = evt_tx
            .send(RealtimeEvent::Error {
                code: "send_failed".into(),
                message: format!("failed to send session.create: {e}"),
            })
            .await;
        let _ = evt_tx
            .send(RealtimeEvent::Closed {
                reason: "send_failed".into(),
            })
            .await;
        return;
    }

    let mut session_ready = false;
    let mut muted = false;
    let mut pcm_queue: VecDeque<i16> = VecDeque::with_capacity(S2S_FRAME_SAMPLES * 16);
    let silence_b64 = base64::engine::general_purpose::STANDARD.encode(vec![0u8; S2S_FRAME_BYTES]);
    let mut frame_bytes = Vec::with_capacity(S2S_FRAME_BYTES);
    let mut pacer = tokio::time::interval(Duration::from_millis(20));
    pacer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let close_reason: String = loop {
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(RealtimeCommand::Audio16k(samples)) => {
                        if !muted {
                            pcm_queue.extend(samples);
                            if pcm_queue.len() > MAX_UPSTREAM_SAMPLES {
                                let drop_n = pcm_queue.len() - MAX_UPSTREAM_SAMPLES;
                                pcm_queue.drain(..drop_n);
                            }
                        }
                    }
                    Some(RealtimeCommand::GateSilence) => {
                        pcm_queue.clear();
                    }
                    Some(RealtimeCommand::MuteChanged(is_muted)) => {
                        if muted != is_muted {
                            muted = is_muted;
                            if muted {
                                pcm_queue.clear();
                            }
                            if session_ready {
                                let ev_type = if muted {
                                    "input_audio_mute.commit"
                                } else {
                                    "input_audio_unmute.commit"
                                };
                                let msg = json!({ "type": ev_type }).to_string();
                                if ws_tx.send(Message::Text(msg.into())).await.is_err() {
                                    break "ws_write_error".into();
                                }
                            }
                        }
                    }
                    Some(RealtimeCommand::ToolResult { call_id, text }) => {
                        let payload = build_tool_result_payload(&call_id, &text).to_string();
                        if ws_tx.send(Message::Text(payload.into())).await.is_err() {
                            break "ws_write_error".into();
                        }
                    }
                    Some(RealtimeCommand::Close) | None => {
                        let _ = ws_tx
                            .send(Message::Text(json!({ "type": "session.close" }).to_string().into()))
                            .await;
                        let _ = ws_tx.close().await;
                        break "client_closed".into();
                    }
                }
            }
            _ = pacer.tick(), if session_ready && !muted => {
                let b64 = if pcm_queue.is_empty() {
                    silence_b64.clone()
                } else {
                    frame_bytes.clear();
                    for _ in 0..S2S_FRAME_SAMPLES {
                        let s = pcm_queue.pop_front().unwrap_or(0);
                        frame_bytes.extend_from_slice(&s.to_le_bytes());
                    }
                    base64::engine::general_purpose::STANDARD.encode(&frame_bytes)
                };
                let frame = json!({
                    "type": "input_audio_buffer.append",
                    "audio": b64
                })
                .to_string();
                if ws_tx.send(Message::Text(frame.into())).await.is_err() {
                    break "ws_write_error".into();
                }
            }
            incoming = ws_rx.next() => {
                match incoming {
                    Some(Ok(Message::Text(txt))) => {
                        if let Ok(v) = serde_json::from_str::<Value>(txt.as_str()) {
                            let events = parse_server_event(&v);
                            let mut should_close_reason: Option<String> = None;
                            for ev in events {
                                if matches!(ev, RealtimeEvent::SessionReady { .. }) {
                                    session_ready = true;
                                    if muted {
                                        let msg = json!({ "type": "input_audio_mute.commit" }).to_string();
                                        if ws_tx.send(Message::Text(msg.into())).await.is_err() {
                                            should_close_reason = Some("ws_write_error".into());
                                            break;
                                        }
                                    }
                                }
                                if let RealtimeEvent::Closed { reason } = ev {
                                    should_close_reason = Some(reason);
                                    break;
                                }
                                if evt_tx.send(ev).await.is_err() {
                                    should_close_reason = Some("receiver_dropped".into());
                                    break;
                                }
                            }
                            if let Some(reason) = should_close_reason {
                                break reason;
                            }
                        }
                    }
                    Some(Ok(Message::Ping(p))) => {
                        let _ = ws_tx.send(Message::Pong(p)).await;
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        break "ws_eof".into();
                    }
                    Some(Err(e)) => {
                        let _ = evt_tx
                            .send(RealtimeEvent::Error {
                                code: "ws_read_error".into(),
                                message: format!("local realtime read error: {e}"),
                            })
                            .await;
                        break "ws_read_error".into();
                    }
                    Some(Ok(_)) => {}
                }
            }
        }
    };

    let _ = evt_tx
        .send(RealtimeEvent::Closed {
            reason: close_reason,
        })
        .await;
}

pub async fn test_connection(config: &RealtimeConfig, api_key: Option<&str>) -> Value {
    let t0 = Instant::now();
    let endpoint = config.effective_endpoint();
    if endpoint.is_empty() {
        return json!({
            "ok": false,
            "provider": "local",
            "endpoint": endpoint,
            "detail": "local realtime endpoint is not configured"
        });
    }
    let req = match build_local_ws_request(&endpoint, api_key) {
        Ok(r) => r,
        Err(detail) => {
            return json!({ "ok": false, "provider": "local", "endpoint": endpoint, "detail": detail });
        }
    };
    let conn = tokio::time::timeout(
        Duration::from_secs(6),
        tokio_tungstenite::connect_async(req),
    )
    .await;
    let (mut ws, _) = match conn {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => {
            return json!({
                "ok": false,
                "provider": "local",
                "endpoint": endpoint,
                "latency_ms": t0.elapsed().as_millis() as u64,
                "detail": format!("connect failed: {e}")
            });
        }
        Err(_) => {
            return json!({
                "ok": false,
                "provider": "local",
                "endpoint": endpoint,
                "latency_ms": t0.elapsed().as_millis() as u64,
                "detail": "connect timed out (6s)"
            });
        }
    };

    let create = json!({
        "type": "session.create",
        "session": {
            "model": config.effective_model(),
            "instructions": "connection check",
            "audio": {
                "input": { "format": { "type": "pcm", "rate": S2S_INPUT_SAMPLE_RATE } },
                "output": {
                    "format": { "type": "pcm_s16le", "rate": S2S_OUTPUT_SAMPLE_RATE },
                    "voice": config.effective_voice()
                }
            }
        }
    });
    let _ = ws.send(Message::Text(create.to_string().into())).await;
    let resp = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
    let _ = ws
        .send(Message::Text(
            json!({ "type": "session.close" }).to_string().into(),
        ))
        .await;
    let _ = ws.close(None).await;

    match resp {
        Ok(Some(Ok(Message::Text(txt)))) => {
            if let Ok(v) = serde_json::from_str::<Value>(txt.as_str()) {
                if v.get("type").and_then(Value::as_str) == Some("session.created") {
                    return json!({
                        "ok": true,
                        "provider": "local",
                        "endpoint": endpoint,
                        "session_id": v["session"]["id"],
                        "latency_ms": t0.elapsed().as_millis() as u64,
                        "detail": "local S2S session.created verified"
                    });
                }
            }
            json!({
                "ok": false,
                "provider": "local",
                "endpoint": endpoint,
                "latency_ms": t0.elapsed().as_millis() as u64,
                "detail": "unexpected response from local S2S server"
            })
        }
        _ => json!({
            "ok": false,
            "provider": "local",
            "endpoint": endpoint,
            "latency_ms": t0.elapsed().as_millis() as u64,
            "detail": "timed out waiting for session.created"
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_fifo_cap_is_240ms() {
        assert_eq!(MAX_UPSTREAM_SAMPLES, 3840);
    }
}
