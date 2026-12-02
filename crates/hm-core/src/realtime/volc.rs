//! Volcengine Doubao Realtime Voice 3.0 (Seeduplex) WebSocket client.
//!
//! Verified live wire contract (`wss://openspeech.bytedance.com/api/v3/duplex/realtime/dialogue`):
//! - Handshake header: `X-Api-Key`, `X-Api-Connect-Id`
//! - Init: `session.create` (`model: "1.2.6.1"`, `audio.input = pcm 16000`,
//!   `audio.output = pcm_s16le 24000`, `voice`, single `dispatch_home_command` tool)
//! - Upstream audio: strict 20 ms paced `input_audio_buffer.append` (640 B s16le,
//!   silence keep-alive when idle) + `input_audio_mute.commit` / `unmute.commit`
//! - Downstream:
//!   - `session.created`
//!   - `conversation.item.input_audio_transcription.started` / `.completed`
//!   - `response.output_audio.started` / `.delta` (raw 24 kHz s16le) / `.done`
//!   - `response.output_text.done`
//!   - `response.function_call_arguments.done` (`items: [{call_id, name, arguments}]`)
//! - Tool feedback:
//!   `conversation.item.create` with `items: [{type:"message", role:"tool", call_id, content:[{type:"input_text", text}]}]`
//! - Shutdown: `session.close`

use super::{
    cerebellum_tool_schema, RealtimeCommand, RealtimeEvent, RealtimeSessionParams, S2S_FRAME_BYTES,
    S2S_FRAME_SAMPLES, S2S_INPUT_SAMPLE_RATE, S2S_OUTPUT_SAMPLE_RATE,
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

fn build_ws_request(
    endpoint: &str,
    api_key: &str,
) -> Result<tokio_tungstenite::tungstenite::http::Request<()>, String> {
    let mut req = endpoint
        .into_client_request()
        .map_err(|e| format!("invalid volc realtime endpoint: {e}"))?;
    let key_val = HeaderValue::from_str(api_key)
        .map_err(|_| "invalid characters in volc api key".to_string())?;
    let conn_id = crate::id::next("S2S");
    let conn_val = HeaderValue::from_str(&conn_id)
        .map_err(|_| "failed to format X-Api-Connect-Id".to_string())?;
    req.headers_mut().insert("X-Api-Key", key_val);
    req.headers_mut().insert("X-Api-Connect-Id", conn_val);
    Ok(req)
}

pub(super) fn build_session_create_payload(params: &RealtimeSessionParams) -> Value {
    json!({
        "type": "session.create",
        "session": {
            "model": params.config.effective_model(),
            "instructions": params.instructions,
            "audio": {
                "input": {
                    "format": {
                        "type": "pcm",
                        "rate": S2S_INPUT_SAMPLE_RATE
                    }
                },
                "output": {
                    "format": {
                        "type": "pcm_s16le",
                        "rate": S2S_OUTPUT_SAMPLE_RATE
                    },
                    "voice": params.config.effective_voice()
                }
            },
            "tools": [cerebellum_tool_schema()]
        },
        "extension": {
            "asr": {},
            "tts": {},
            "dialog": {}
        }
    })
}

pub(super) fn build_tool_result_payload(call_id: &str, text: &str) -> Value {
    json!({
        "type": "conversation.item.create",
        "items": [
            {
                "type": "message",
                "role": "tool",
                "call_id": call_id,
                "content": [
                    {
                        "type": "input_text",
                        "text": text
                    }
                ]
            }
        ]
    })
}

pub(super) fn parse_server_event(v: &Value) -> Vec<RealtimeEvent> {
    let mut out = Vec::new();
    let kind = v.get("type").and_then(Value::as_str).unwrap_or_default();
    match kind {
        "session.created" => {
            let sid = v["session"]["id"].as_str().unwrap_or_default().to_string();
            out.push(RealtimeEvent::SessionReady { session_id: sid });
        }
        "input_audio_buffer.speech_started"
        | "conversation.item.input_audio_transcription.started" => {
            out.push(RealtimeEvent::UserSpeechStarted);
        }
        "conversation.item.input_audio_transcription.completed" => {
            let text = v
                .get("text")
                .or_else(|| v.get("transcript"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            if !text.is_empty() {
                out.push(RealtimeEvent::UserTranscript {
                    text,
                    is_final: true,
                });
            }
        }
        "response.output_audio.started" => {
            out.push(RealtimeEvent::AssistantAudioStarted);
        }
        "response.output_audio.delta" => {
            if let Some(b64) = v.get("delta").and_then(Value::as_str) {
                if let Ok(pcm) = base64::engine::general_purpose::STANDARD.decode(b64) {
                    if !pcm.is_empty() {
                        out.push(RealtimeEvent::AssistantAudioDelta {
                            pcm_s16le: pcm,
                            sample_rate: S2S_OUTPUT_SAMPLE_RATE,
                        });
                    }
                }
            }
        }
        "response.output_audio.done" => {
            out.push(RealtimeEvent::AssistantAudioDone);
        }
        "response.output_text.done" => {
            let text = v
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            if !text.is_empty() {
                out.push(RealtimeEvent::AssistantTextDone { text });
            }
        }
        "response.function_call_arguments.done" => {
            if let Some(items) = v.get("items").and_then(Value::as_array) {
                for item in items {
                    let call_id = item
                        .get("call_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let args_raw = item
                        .get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}");
                    let intent = serde_json::from_str::<Value>(args_raw)
                        .ok()
                        .and_then(|a| {
                            a.get("intent")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .map(str::to_string)
                        })
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| args_raw.trim().to_string());
                    if !call_id.is_empty() && !intent.is_empty() {
                        out.push(RealtimeEvent::CommandDispatch { call_id, intent });
                    }
                }
            }
        }
        "error" => {
            let code = v["error"]["code"]
                .as_str()
                .map(str::to_string)
                .or_else(|| v["error"]["code"].as_i64().map(|n| n.to_string()))
                .unwrap_or_else(|| "volc_error".into());
            let message = v["error"]["message"]
                .as_str()
                .unwrap_or("unknown realtime error")
                .to_string();
            out.push(RealtimeEvent::Error { code, message });
        }
        "session.closed" => {
            out.push(RealtimeEvent::Closed {
                reason: "server_closed".into(),
            });
        }
        other => {
            if !other.is_empty() {
                tracing::debug!(event_type = other, "volc realtime unhandled event");
            }
        }
    }
    out
}

pub async fn run_session(
    params: RealtimeSessionParams,
    mut cmd_rx: mpsc::Receiver<RealtimeCommand>,
    evt_tx: mpsc::Sender<RealtimeEvent>,
) {
    let Some(api_key) = params
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        let _ = evt_tx
            .send(RealtimeEvent::Error {
                code: "missing_api_key".into(),
                message: "VOLC_API_KEY is not configured for realtime S2S".into(),
            })
            .await;
        let _ = evt_tx
            .send(RealtimeEvent::Closed {
                reason: "missing_api_key".into(),
            })
            .await;
        return;
    };

    let endpoint = params.config.effective_endpoint();
    let req = match build_ws_request(&endpoint, api_key) {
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
        Ok(Ok((ws, _resp))) => ws,
        Ok(Err(e)) => {
            let _ = evt_tx
                .send(RealtimeEvent::Error {
                    code: "connect_failed".into(),
                    message: format!("volc realtime connect failed: {e}"),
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
                    message: "volc realtime handshake timed out (10s)".into(),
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
                                message: format!("volc realtime read error: {e}"),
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

/// Fast health probe: WS handshake + `session.create` -> `session.created` -> `session.close`.
pub async fn test_connection(config: &RealtimeConfig, api_key: Option<&str>) -> Value {
    let t0 = Instant::now();
    let endpoint = config.effective_endpoint();
    let Some(key) = api_key.map(str::trim).filter(|s| !s.is_empty()) else {
        return json!({
            "ok": false,
            "provider": "volc",
            "endpoint": endpoint,
            "detail": "missing VOLC_API_KEY (set realtime api_key or configure volc TTS key)"
        });
    };
    let req = match build_ws_request(&endpoint, key) {
        Ok(r) => r,
        Err(detail) => {
            return json!({ "ok": false, "provider": "volc", "endpoint": endpoint, "detail": detail });
        }
    };
    let conn = tokio::time::timeout(
        Duration::from_secs(8),
        tokio_tungstenite::connect_async(req),
    )
    .await;
    let (mut ws, _) = match conn {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => {
            return json!({
                "ok": false,
                "provider": "volc",
                "endpoint": endpoint,
                "latency_ms": t0.elapsed().as_millis() as u64,
                "detail": format!("handshake failed: {e}")
            });
        }
        Err(_) => {
            return json!({
                "ok": false,
                "provider": "volc",
                "endpoint": endpoint,
                "latency_ms": t0.elapsed().as_millis() as u64,
                "detail": "handshake timed out (8s)"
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
    if let Err(e) = ws.send(Message::Text(create.to_string().into())).await {
        return json!({
            "ok": false,
            "provider": "volc",
            "endpoint": endpoint,
            "latency_ms": t0.elapsed().as_millis() as u64,
            "detail": format!("session.create failed: {e}")
        });
    }

    let resp = tokio::time::timeout(Duration::from_secs(6), ws.next()).await;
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
                        "provider": "volc",
                        "endpoint": endpoint,
                        "model": config.effective_model(),
                        "voice": config.effective_voice(),
                        "session_id": v["session"]["id"],
                        "latency_ms": t0.elapsed().as_millis() as u64,
                        "detail": "Seeduplex 3.0 session.created verified"
                    });
                }
                return json!({
                    "ok": false,
                    "provider": "volc",
                    "endpoint": endpoint,
                    "latency_ms": t0.elapsed().as_millis() as u64,
                    "detail": v["error"]["message"].as_str().unwrap_or(txt.as_str())
                });
            }
            json!({
                "ok": false,
                "provider": "volc",
                "endpoint": endpoint,
                "latency_ms": t0.elapsed().as_millis() as u64,
                "detail": "non-JSON response from volc realtime"
            })
        }
        Ok(Some(Err(e))) => json!({
            "ok": false,
            "provider": "volc",
            "endpoint": endpoint,
            "latency_ms": t0.elapsed().as_millis() as u64,
            "detail": format!("read error: {e}")
        }),
        _ => json!({
            "ok": false,
            "provider": "volc",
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
    fn parses_seeduplex_tool_call_and_audio_events() {
        let fc = json!({
            "type": "response.function_call_arguments.done",
            "items": [{
                "call_id": "call-1",
                "name": "dispatch_home_command",
                "arguments": "{\"intent\":\"关闭客厅灯\"}"
            }]
        });
        let evs = parse_server_event(&fc);
        assert_eq!(evs.len(), 1);
        match &evs[0] {
            RealtimeEvent::CommandDispatch { call_id, intent } => {
                assert_eq!(call_id, "call-1");
                assert_eq!(intent, "关闭客厅灯");
            }
            other => panic!("unexpected event: {other:?}"),
        }

        let tr = build_tool_result_payload("call-1", "客厅灯已关");
        assert_eq!(tr["type"], "conversation.item.create");
        assert_eq!(tr["items"][0]["role"], "tool");
        assert_eq!(tr["items"][0]["call_id"], "call-1");
        assert_eq!(tr["items"][0]["content"][0]["text"], "客厅灯已关");
    }

    #[test]
    fn parses_both_barge_in_speech_started_events() {
        for ev_type in [
            "input_audio_buffer.speech_started",
            "conversation.item.input_audio_transcription.started",
        ] {
            let evs = parse_server_event(&json!({ "type": ev_type }));
            assert_eq!(evs.len(), 1, "expected 1 event for {ev_type}");
            assert!(
                matches!(evs[0], RealtimeEvent::UserSpeechStarted),
                "expected UserSpeechStarted for {ev_type}, got {:?}",
                evs[0]
            );
        }
    }

    #[test]
    fn upstream_fifo_cap_is_240ms() {
        assert_eq!(MAX_UPSTREAM_SAMPLES, 3840);
    }
}
