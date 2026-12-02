//! Full-duplex Speech-to-Speech (S2S) chat session manager & Cerebellum Bridge.
//!
//! Architecture ("Two Conversation Ports + One Cerebellum Hub"):
//! - Half-duplex (everyday default): `hm-core` cascaded ASR -> LLM -> TTS.
//! - Full-duplex (on-demand chat mode): S2S realtime provider handles continuous
//!   audio conversation and interruptions; `hm-core` remains the sole executor
//!   for household control, reminders, music, room memory, and Master Brain
//!   delegation via `dispatch_home_command`.
//!
//! Safety & isolation guarantees (#11):
//! 1. Every S2S session carries a monotonic `s2s_gen`; late audio deltas or
//!    cerebellum results from a superseded/closed session are strictly dropped.
//! 2. Four hard exit fuses always return the speaker cleanly to `half` duplex:
//!    - Offline KWS retreat word / physical Action button
//!    - Explicit exit via voice ("退出全双工"/"结束聊天"/"切回半双工") or API/UI
//!    - Idle silence watchdog (`idle_timeout_secs`, default 120s)
//!    - Media playback start (music/story/radio) or upstream WS disconnect/error
//! 3. Cross-port continuity: recent room messages are summarized into the S2S
//!    instructions on entry, and completed S2S turns are summarized back into
//!    the room's `SessionStore` on exit.

use super::*;
use crate::config::{ConfigService, RealtimeProviderKind};
use crate::realtime::{
    build_default_instructions, spawn_session, RealtimeCommand, RealtimeEvent,
    RealtimeSessionParams, S2S_INPUT_SAMPLE_RATE, S2S_OUTPUT_SAMPLE_RATE,
};
use serde_json::{json, Value};
use std::time::Duration;

/// Maximum PCM payload bytes per `PlayChunk` frame (16 KiB = ~341 ms @ 24 kHz s16le).
const S2S_PLAY_CHUNK_BYTES: usize = 16_384;
/// Post-playback echo guard window (ms) covering ALSA ring drain + room reverb.
const S2S_POST_PLAY_GUARD_MS: u64 = 350;
/// Post-barge-in flush guard window (ms) after `stop_all_plays`.
const S2S_POST_STOP_GUARD_MS: u64 = 250;
/// Maximum wall time for a single Cerebellum command dispatched from S2S.
const CEREBELLUM_COMMAND_TIMEOUT: Duration = Duration::from_secs(25);
/// Maximum transcript pairs retained in memory for exit summary.
const MAX_SUMMARY_TURNS: usize = 12;

#[derive(Default)]
pub(super) struct S2sStore {
    next_gen: u64,
    sessions: HashMap<String, S2sDeviceSession>,
    last_error: HashMap<String, String>,
    /// Devices waiting for the half-duplex confirmation turn to finish before
    /// starting S2S (set when entered via voice `system.duplex(mode="full")`).
    pending_start: HashMap<String, u64>,
}

/// Objective echo evidence collected on the uplink during a session: how loud the
/// post-AEC microphone signal is, and how often the device VAD calls it "speech", split by
/// whether the assistant was playing at that moment. With the user silent, the playing-side
/// numbers ARE the self-hearing: `playing_max_vad_run` >= 3 means a VAD-based barge-in would
/// have fired on the assistant's own voice.
#[derive(Default, Clone)]
struct EchoStats {
    playing_blocks: u64,
    playing_speech_blocks: u64,
    playing_rms_sum_db: f64,
    playing_rms_max_db: Option<f64>,
    playing_run: u64,
    playing_max_run: u64,
    idle_blocks: u64,
    idle_speech_blocks: u64,
    idle_rms_sum_db: f64,
    gated_blocks: u64,
    double_talk_opens: u64,
    degraded_blocks: u64,
}

impl EchoStats {
    fn record(
        &mut self,
        playing: bool,
        speech: Option<bool>,
        rms_db: f64,
        gated: bool,
        double_talk_open: bool,
        degraded: bool,
    ) {
        if gated {
            self.gated_blocks += 1;
        }
        if double_talk_open {
            self.double_talk_opens += 1;
        }
        if degraded {
            self.degraded_blocks += 1;
        }
        let speech = speech.unwrap_or(false);
        if playing {
            self.playing_blocks += 1;
            self.playing_rms_sum_db += rms_db;
            self.playing_rms_max_db =
                Some(self.playing_rms_max_db.map_or(rms_db, |m| m.max(rms_db)));
            if speech {
                self.playing_speech_blocks += 1;
                self.playing_run += 1;
                self.playing_max_run = self.playing_max_run.max(self.playing_run);
            } else {
                self.playing_run = 0;
            }
        } else {
            self.playing_run = 0;
            self.idle_blocks += 1;
            self.idle_rms_sum_db += rms_db;
            if speech {
                self.idle_speech_blocks += 1;
            }
        }
    }

    fn to_json(&self) -> Value {
        let avg = |sum: f64, n: u64| -> Value {
            if n == 0 {
                Value::Null
            } else {
                json!((sum / n as f64 * 10.0).round() / 10.0)
            }
        };
        let ratio = |a: u64, b: u64| -> Value {
            if b == 0 {
                Value::Null
            } else {
                json!((a as f64 / b as f64 * 1000.0).round() / 1000.0)
            }
        };
        json!({
            "playing_blocks": self.playing_blocks,
            "playing_rms_avg_db": avg(self.playing_rms_sum_db, self.playing_blocks),
            "playing_rms_max_db": self.playing_rms_max_db.map(|v| (v * 10.0).round() / 10.0),
            "playing_vad_speech_ratio": ratio(self.playing_speech_blocks, self.playing_blocks),
            "playing_max_vad_run": self.playing_max_run,
            "idle_blocks": self.idle_blocks,
            "idle_rms_avg_db": avg(self.idle_rms_sum_db, self.idle_blocks),
            "idle_vad_speech_ratio": ratio(self.idle_speech_blocks, self.idle_blocks),
            "gated_blocks": self.gated_blocks,
            "double_talk_opens": self.double_talk_opens,
            "degraded_blocks": self.degraded_blocks,
        })
    }
}

fn block_rms_db(pcm: &[i16]) -> f64 {
    if pcm.is_empty() {
        return -120.0;
    }
    let mean_sq = pcm.iter().map(|s| (*s as f64) * (*s as f64)).sum::<f64>() / pcm.len() as f64;
    (20.0 * (mean_sq.sqrt() / 32768.0).max(1e-6).log10()).max(-120.0)
}

/// Sliding pre-roll blocks (2 × 80 ms = 160 ms) retained while `echo_gated` is
/// closed during playback so the first syllable of a user barge-in (captured
/// during the gateway's 2-block double-talk confirmation) is prepended when the
/// gate opens.
const S2S_GATE_PREROLL_BLOCKS: usize = 2;

struct S2sDeviceSession {
    echo: EchoStats,
    gen: u64,
    provider: String,
    state: String, // "connecting" | "active" | "closing"
    session_id: String,
    started_at_ms: u64,
    last_activity_ms: u64,
    idle_timeout_secs: u64,
    turns: u64,
    tool_dispatches: u64,
    playback_guard_until_ms: u64,
    was_gated: bool,
    gate_preroll: std::collections::VecDeque<Vec<i16>>,
    cmd_tx: mpsc::Sender<RealtimeCommand>,
    transcript: Vec<(String, String)>,
}

fn is_explicit_exit_intent(intent: &str) -> bool {
    let s = intent.trim();
    if s.is_empty() {
        return false;
    }
    const EXIT_PHRASES: &[&str] = &[
        "退出全双工",
        "关闭全双工",
        "切回半双工",
        "切换半双工",
        "结束聊天",
        "退出聊天",
        "关闭聊天模式",
        "退出聊天模式",
        "退下",
        "退下吧",
        "再见",
        "拜拜",
    ];
    EXIT_PHRASES.iter().any(|p| s.contains(p))
}

fn load_recent_room_context(store: &Arc<Store>, device: &str) -> String {
    let sessions = crate::session::SessionStore::new(store.clone());
    let Ok(sid) = sessions.device_session_id(device) else {
        return String::new();
    };
    let Ok(msgs) = sessions.messages(&sid) else {
        return String::new();
    };
    let tail: Vec<String> = msgs
        .iter()
        .rev()
        .filter(|m| matches!(m["role"].as_str(), Some("user" | "assistant")))
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .filter_map(|m| {
            let role = if m["role"].as_str() == Some("user") {
                "用户"
            } else {
                "小瑞"
            };
            let content = m["content"].as_str()?.trim();
            if content.is_empty() {
                return None;
            }
            let clipped: String = content.chars().take(80).collect();
            Some(format!("{role}：{clipped}"))
        })
        .collect();
    tail.join("\n")
}

fn save_s2s_summary_to_session(
    store: &Arc<Store>,
    device: &str,
    turns: &[(String, String)],
    reason: &str,
) {
    if turns.is_empty() {
        return;
    }
    let sessions = crate::session::SessionStore::new(store.clone());
    let Ok(sid) = sessions.device_session_id(device) else {
        return;
    };
    let mut lines = Vec::new();
    for (role, text) in turns
        .iter()
        .rev()
        .take(6)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let label = if role == "user" { "用户" } else { "小瑞" };
        let clipped: String = text.trim().chars().take(120).collect();
        if !clipped.is_empty() {
            lines.push(format!("{label}：{clipped}"));
        }
    }
    if lines.is_empty() {
        return;
    }
    let user_note = format!("[全双工聊天记录（已退出：{reason}）]");
    let body = lines.join("\n");
    let _ = sessions.append(&sid, "user", &user_note);
    let _ = sessions.append(&sid, "assistant", &body);
}

impl VoicePipeline {
    /// Fast check: is `device` currently in an active/connecting S2S chat session?
    pub fn is_s2s_active(&self, device: &str) -> bool {
        crate::lock_or_recover(&self.s2s, "voice.s2s")
            .sessions
            .contains_key(device)
    }

    /// Snapshot of S2S state for `/api/v0/mode` and management API responses.
    pub fn s2s_snapshot_for(&self, device: &str) -> Value {
        let store = crate::lock_or_recover(&self.s2s, "voice.s2s");
        if let Some(sess) = store.sessions.get(device) {
            json!({
                "active": true,
                "state": sess.state,
                "generation": sess.gen,
                "provider": sess.provider,
                "session_id": sess.session_id,
                "started_at_ms": sess.started_at_ms,
                "last_activity_ms": sess.last_activity_ms,
                "idle_timeout_secs": sess.idle_timeout_secs,
                "turns": sess.turns,
                "tool_dispatches": sess.tool_dispatches,
                "last_error": store.last_error.get(device),
                "echo": sess.echo.to_json(),
            })
        } else {
            json!({
                "active": false,
                "state": "idle",
                "generation": 0,
                "provider": Value::Null,
                "session_id": Value::Null,
                "started_at_ms": Value::Null,
                "last_activity_ms": Value::Null,
                "idle_timeout_secs": Value::Null,
                "turns": 0,
                "tool_dispatches": 0,
                "last_error": store.last_error.get(device),
                "echo": Value::Null,
            })
        }
    }

    /// Forward raw post-AEC 16 kHz mono PCM to the active S2S session, gated by
    /// the gateway's hardware-reference double-talk detector (`echo_gated`) so
    /// residual speaker echo never feeds a self-hearing loop while genuine user
    /// barge-in streams through immediately with zero FIFO latency buildup.
    /// Returns `true` if consumed by S2S (caller skips half-duplex VAD/ASR).
    pub(super) fn forward_audio_to_s2s(
        &self,
        device: &str,
        pcm: &[i16],
        channels: u16,
        sample_rate: u32,
        vad: Option<bool>,
        echo_gated: Option<bool>,
    ) -> bool {
        if !self.is_s2s_active(device) {
            return false;
        }
        let now = id::now_ms();
        // Lock ordering: hub -> mic_levels -> s2s (never nested).
        // Gateway emits EchoHealth::Unknown ("idle_unlocked") whenever playback
        // is idle or right after snd_pcm_drop / on_dac_drop() (often arriving
        // before StopReceipt clears hub_live.voice), and emits "degraded"
        // ("ref_unlocked") only when active playback loses its reference lock.
        // Only "degraded" represents an active echo-path failure.
        let playing_live = self.hub_live(device).voice;
        let echo_health_degraded = crate::lock_or_recover(&self.mic_levels, "voice.mic_levels")
            .get(device)
            .and_then(|st| st.echo_health.as_deref())
            .is_some_and(|h| h == "degraded");
        if sample_rate != S2S_INPUT_SAMPLE_RATE || pcm.is_empty() {
            return true;
        }
        let mono: Vec<i16> = if channels == 2 {
            pcm.iter().step_by(2).copied().collect()
        } else {
            pcm.to_vec()
        };
        let rms = block_rms_db(&mono);
        enum UplinkAction {
            SendAudio(mpsc::Sender<RealtimeCommand>, Vec<i16>),
            SendGateSilence(mpsc::Sender<RealtimeCommand>),
            HoldSilence,
        }
        let action = {
            let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
            let Some(sess) = s2s.sessions.get_mut(device) else {
                return false;
            };
            let in_guard_tail = now < sess.playback_guard_until_ms;
            let playing_or_tail = playing_live || in_guard_tail;
            let (gated, double_talk_open) = match echo_gated {
                Some(true) => (true, false),
                Some(false) => {
                    if playing_or_tail && echo_health_degraded {
                        (true, false)
                    } else {
                        (false, playing_live)
                    }
                }
                None => (playing_or_tail || echo_health_degraded, false),
            };
            sess.echo.record(
                playing_or_tail,
                vad,
                rms,
                gated,
                double_talk_open,
                playing_or_tail && echo_health_degraded,
            );
            if gated {
                if playing_or_tail {
                    if sess.gate_preroll.len() >= S2S_GATE_PREROLL_BLOCKS {
                        sess.gate_preroll.pop_front();
                    }
                    sess.gate_preroll.push_back(mono);
                } else {
                    sess.gate_preroll.clear();
                }
                if !sess.was_gated {
                    UplinkAction::SendGateSilence(sess.cmd_tx.clone())
                } else {
                    UplinkAction::HoldSilence
                }
            } else {
                let mut payload = Vec::new();
                if sess.was_gated && playing_live && !sess.gate_preroll.is_empty() {
                    let pre_len: usize = sess.gate_preroll.iter().map(Vec::len).sum();
                    payload.reserve(pre_len + mono.len());
                    for prev in sess.gate_preroll.drain(..) {
                        payload.extend_from_slice(&prev);
                    }
                    payload.extend_from_slice(&mono);
                } else {
                    sess.gate_preroll.clear();
                    payload = mono;
                }
                sess.was_gated = false;
                UplinkAction::SendAudio(sess.cmd_tx.clone(), payload)
            }
        };
        match action {
            UplinkAction::SendGateSilence(tx) => {
                if tx.try_send(RealtimeCommand::GateSilence).is_ok() {
                    let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
                    if let Some(sess) = s2s.sessions.get_mut(device) {
                        sess.was_gated = true;
                    }
                }
            }
            UplinkAction::HoldSilence => {}
            UplinkAction::SendAudio(tx, payload) => {
                let _ = tx.try_send(RealtimeCommand::Audio16k(payload));
            }
        }
        true
    }

    /// Spoken (local, cloud-free) confirmation that the S2S chat mode has ended.
    fn play_s2s_exit_cue(&self, device: &str) {
        let phrase = crate::lock_or_recover(&self.settings, "voice.settings")
            .effective_for(device)
            .retreat_ack
            .trim()
            .to_string();
        if phrase.is_empty() {
            return;
        }
        let manifest = self.load_ack_manifest();
        if !self.ack_ready(&phrase, &manifest) {
            self.note(
                "s2s_exit_cue_skipped",
                json!({ "device": device, "reason": "ack_not_ready", "phrase": phrase }),
            );
            return;
        }
        let Some(permit) = self.output_permit(device, None) else {
            return;
        };
        if self
            .play_local_ack_at(device, &phrase, "s2s_exit_ack", permit)
            .is_some()
        {
            self.note(
                "s2s_exit_cue",
                json!({ "device": device, "phrase": phrase }),
            );
        }
    }

    /// Cancel any pending delayed S2S start for `device` (e.g. on retreat/stop/offline).
    pub(super) fn cancel_pending_s2s_start(&self, device: &str) {
        crate::lock_or_recover(&self.s2s, "voice.s2s")
            .pending_start
            .remove(device);
    }

    /// Revert gateway and persisted `duplex_requested` for `device` back to `"half"`.
    pub fn revert_duplex_to_half(&self, device: &str, reason: &str) {
        let _ = self.hub.mode_set(device, "half");
        let needs_persist = {
            let settings = crate::lock_or_recover(&self.settings, "voice.settings");
            settings.duplex_requested.get(device).map(String::as_str) != Some("half")
        };
        if needs_persist {
            let _ = self.edit_settings_checked(
                "s2s",
                &format!("device {device}: revert to half duplex ({reason})"),
                |s| {
                    s.duplex_requested.insert(device.to_string(), "half".into());
                    Ok(())
                },
            );
        }
    }

    /// Terminate every active S2S session during factory reset without taking `settings_edit_gate`.
    pub(super) fn stop_all_s2s_for_reset(&self) {
        let sessions: Vec<(String, S2sDeviceSession)> = {
            let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
            s2s.pending_start.clear();
            s2s.last_error.clear();
            s2s.sessions.drain().collect()
        };
        for (device, sess) in sessions {
            let _ = sess.cmd_tx.try_send(RealtimeCommand::Close);
            let _ = self.hub.stop_all_plays(&device);
            let _ = self.hub.mode_set(&device, "half");
        }
    }

    /// Notify active S2S session when hardware mute toggles.
    pub(super) fn notify_s2s_mute(&self, device: &str, muted: bool) {
        let tx = {
            let s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
            s2s.sessions.get(device).map(|s| s.cmd_tx.clone())
        };
        if let Some(tx) = tx {
            let _ = tx.try_send(RealtimeCommand::MuteChanged(muted));
        }
    }

    /// Schedule S2S start after the current half-duplex confirmation turn finishes
    /// (used when the user enters full-duplex by voice via `system.duplex`).
    pub(crate) fn schedule_s2s_start_after_voice_turn(self: &Arc<Self>, device: &str) {
        let cfg_svc = ConfigService::new(self.store.clone());
        let Ok(rt_cfg) = cfg_svc.realtime() else {
            return;
        };
        if !rt_cfg.is_ready() {
            return;
        }
        let token = {
            let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
            if s2s.sessions.contains_key(device) {
                return;
            }
            s2s.next_gen = s2s.next_gen.saturating_add(1);
            let tok = s2s.next_gen;
            s2s.pending_start.insert(device.to_string(), tok);
            tok
        };
        let pipe = self.clone();
        let dev = device.to_string();
        tokio::spawn(async move {
            // Wait up to 6s for the half-duplex "已切换到全双工" ack to finish playing.
            let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
            // Give the turn loop a brief moment to submit its ack play first.
            tokio::time::sleep(Duration::from_millis(350)).await;
            while tokio::time::Instant::now() < deadline {
                let still_pending = crate::lock_or_recover(&pipe.s2s, "voice.s2s")
                    .pending_start
                    .get(&dev)
                    .copied()
                    == Some(token);
                if !still_pending {
                    return;
                }
                let voice_busy = pipe.hub_live(&dev).voice
                    || crate::lock_or_recover(&pipe.states, "voice.states")
                        .get(&dev)
                        .is_some_and(|st| {
                            st.current_task.is_some()
                                || st.outputs.values().any(|o| {
                                    o.channel == "voice"
                                        && !matches!(
                                            o.stage.as_str(),
                                            "failed" | "unknown" | "stopping"
                                        )
                                })
                        });
                if !voice_busy {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            let claimed = {
                let mut s2s = crate::lock_or_recover(&pipe.s2s, "voice.s2s");
                if s2s.pending_start.get(&dev).copied() == Some(token) {
                    s2s.pending_start.remove(&dev);
                    true
                } else {
                    false
                }
            };
            if !claimed {
                return;
            }
            // Only proceed if the device is still effectively full-duplex.
            if pipe.effective_duplex(&dev) != Duplex::Full {
                return;
            }
            if let Err(err) = pipe.start_s2s_session(&dev, "voice_duplex").await {
                pipe.revert_duplex_to_half(&dev, "voice_s2s_start_failed");
                pipe.note(
                    "s2s_start_failed",
                    json!({ "device": dev, "trigger": "voice_duplex", "error": err }),
                );
            }
        });
    }

    /// Start an on-demand S2S full-duplex chat session on `device`.
    pub async fn start_s2s_session(
        self: &Arc<Self>,
        device: &str,
        trigger: &str,
    ) -> Result<Value, String> {
        let cfg_svc = ConfigService::new(self.store.clone());
        let rt_cfg = cfg_svc
            .realtime()
            .map_err(|e| format!("failed to read realtime config: {e}"))?;
        if !rt_cfg.enabled {
            return Err("realtime S2S is disabled (enable it in Services -> Realtime S2S)".into());
        }
        rt_cfg
            .validate(self.store.allows_loopback_public())
            .map_err(|e| e.to_string())?;
        let (api_key, _) = cfg_svc
            .realtime_api_key(&rt_cfg)
            .map_err(|e| format!("failed to read realtime api key: {e}"))?;
        if matches!(rt_cfg.provider, RealtimeProviderKind::Volc) && api_key.is_none() {
            return Err(
                "missing VOLC_API_KEY (configure realtime api_key or volc TTS api_key)".into(),
            );
        }

        // Already active? Return current snapshot idempotently.
        if self.is_s2s_active(device) {
            return Ok(self.s2s_snapshot_for(device));
        }

        // Ensure gateway negotiates `full` duplex honestly.
        if self.effective_duplex(device) != Duplex::Full {
            let baseline_seq = crate::lock_or_recover(&self.states, "voice.states")
                .get(device)
                .map(|st| st.duplex_report_seq)
                .unwrap_or(0);
            let _ = self.hub.mode_set(device, "full");
            let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            while tokio::time::Instant::now() < wait_deadline {
                let (eff, seq) = crate::lock_or_recover(&self.states, "voice.states")
                    .get(device)
                    .map(|st| {
                        let e = st
                            .duplex
                            .as_ref()
                            .map(|d| d.effective.clone())
                            .unwrap_or_default();
                        (e, st.duplex_report_seq)
                    })
                    .unwrap_or_default();
                if eff == "full" {
                    break;
                }
                if seq > baseline_seq && eff != "full" {
                    return Err(format!(
                        "device '{device}' only negotiated '{eff}' duplex (full duplex unsupported)"
                    ));
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            if self.effective_duplex(device) != Duplex::Full {
                return Err(format!(
                    "device '{device}' did not confirm full duplex (check gateway capability and AEC)"
                ));
            }
        }

        // Clear any pending half-duplex work and mic buffer before taking over.
        {
            let mut states = crate::lock_or_recover(&self.states, "voice.states");
            let st = states.entry(device.to_string()).or_default();
            st.invalidate_live_turn();
            st.barge.reset();
            if let Some(arc) = self.mic_arc(device) {
                crate::lock_or_recover(&arc, "voice.mic.dev").reset();
            }
            self.stop_device_locked(device, st, true);
        }

        let assistant_name = crate::lock_or_recover(&self.settings, "voice.settings")
            .assistant_name
            .clone();
        let room = self.room_of(device);
        let recent_ctx = load_recent_room_context(&self.store, device);
        let instructions =
            build_default_instructions(&assistant_name, &room, &rt_cfg.instructions, &recent_ctx);
        let params = RealtimeSessionParams {
            config: rt_cfg.clone(),
            api_key,
            instructions,
        };
        let (cmd_tx, evt_rx) = spawn_session(params);
        let now = id::now_ms();
        let s2s_gen = {
            let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
            s2s.pending_start.remove(device);
            s2s.next_gen = s2s.next_gen.saturating_add(1);
            let g = s2s.next_gen;
            s2s.last_error.remove(device);
            s2s.sessions.insert(
                device.to_string(),
                S2sDeviceSession {
                    echo: EchoStats::default(),
                    gen: g,
                    provider: rt_cfg.provider.as_str().to_string(),
                    state: "connecting".into(),
                    session_id: String::new(),
                    started_at_ms: now,
                    last_activity_ms: now,
                    idle_timeout_secs: rt_cfg.idle_timeout_secs,
                    turns: 0,
                    tool_dispatches: 0,
                    playback_guard_until_ms: 0,
                    was_gated: false,
                    gate_preroll: std::collections::VecDeque::with_capacity(
                        S2S_GATE_PREROLL_BLOCKS,
                    ),
                    cmd_tx: cmd_tx.clone(),
                    transcript: Vec::new(),
                },
            );
            g
        };

        // Sync initial mute state immediately.
        let initially_muted = crate::lock_or_recover(&self.states, "voice.states")
            .get(device)
            .and_then(|st| st.muted)
            .unwrap_or(false);
        if initially_muted {
            let _ = cmd_tx.try_send(RealtimeCommand::MuteChanged(true));
        }

        self.note(
            "s2s_session_starting",
            json!({
                "device": device,
                "generation": s2s_gen,
                "provider": rt_cfg.provider.as_str(),
                "trigger": trigger,
                "idle_timeout_secs": rt_cfg.idle_timeout_secs,
            }),
        );

        let pipe = self.clone();
        let dev = device.to_string();
        let idle_timeout_ms = rt_cfg.idle_timeout_secs.saturating_mul(1000);
        tokio::spawn(async move {
            pipe.run_s2s_event_loop(dev, s2s_gen, idle_timeout_ms, evt_rx)
                .await;
        });

        Ok(self.s2s_snapshot_for(device))
    }

    /// Stop an active S2S chat session on `device`, revert the speaker cleanly
    /// back to everyday `half` duplex, and persist a brief conversation summary.
    pub fn stop_s2s_session(&self, device: &str, reason: &str, stop_audio: bool) -> Value {
        let removed = {
            let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
            s2s.pending_start.remove(device);
            s2s.sessions.remove(device)
        };
        let Some(sess) = removed else {
            return json!({ "stopped": false, "device": device, "reason": reason });
        };

        let _ = sess.cmd_tx.try_send(RealtimeCommand::Close);
        if stop_audio {
            let _ = self.hub.stop_all_plays(device);
        }

        // Persist compact summary so half-duplex immediately remembers the chat.
        save_s2s_summary_to_session(&self.store, device, &sess.transcript, reason);

        // Return device honestly to everyday `half` duplex (both live gateway AND persisted
        // store so a subsequent reboot never resurrects `full`).
        let _ = self.hub.mode_set(device, "half");
        let needs_persist = {
            let settings = crate::lock_or_recover(&self.settings, "voice.settings");
            settings.duplex_requested.get(device).map(String::as_str) != Some("half")
        };
        if needs_persist {
            let _ = self.edit_settings_checked(
                "s2s",
                &format!("device {device}: s2s closed ({reason}), return to half duplex"),
                |s| {
                    s.duplex_requested.insert(device.to_string(), "half".into());
                    Ok(())
                },
            );
        }
        self.push_assistant_state(device, false);
        // The user must HEAR that the chat mode ended (owner feedback 2026-12-01):
        // reuse the configured, pre-synthesized, cloud-free `retreat_ack` cue for the
        // exits a person causes. System-caused exits (media, offline, error, factory
        // reset) and the physical button (which cuts audio by design) stay silent.
        if matches!(
            reason,
            "kws_retreat" | "voice_exit" | "mode_set_half" | "idle_timeout" | "api_stop"
        ) {
            self.play_s2s_exit_cue(device);
        }
        self.note(
            "s2s_session_closed",
            json!({
                "device": device,
                "generation": sess.gen,
                "provider": sess.provider,
                "session_id": sess.session_id,
                "reason": reason,
                "turns": sess.turns,
                "tool_dispatches": sess.tool_dispatches,
                "duration_ms": id::now_ms().saturating_sub(sess.started_at_ms),
                "echo": sess.echo.to_json(),
            }),
        );
        json!({
            "stopped": true,
            "device": device,
            "generation": sess.gen,
            "reason": reason,
            "turns": sess.turns,
            "tool_dispatches": sess.tool_dispatches,
        })
    }

    async fn run_s2s_event_loop(
        self: Arc<Self>,
        device: String,
        s2s_gen: u64,
        idle_timeout_ms: u64,
        mut evt_rx: mpsc::Receiver<RealtimeEvent>,
    ) {
        let mut active_play_id: Option<String> = None;
        let mut play_seq: u64 = 0;
        // Set on `UserSpeechStarted` barge-in so in-flight late audio deltas from
        // the interrupted response are discarded instead of re-opening playback;
        // cleared on the next `AssistantAudioStarted` or `AssistantAudioDone`.
        let mut drop_deltas_until_next_start = false;
        let mut watchdog = tokio::time::interval(Duration::from_millis(250));
        watchdog.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Media plays that already existed (typically the ones `start_s2s_session`
        // just stopped and whose stop receipt is still in flight) must not count as
        // "media started during S2S": only a NEW media play makes S2S yield.
        let preexisting_media: std::collections::HashSet<String> = self
            .hub
            .active_plays_for(&device)
            .into_iter()
            .filter(|(_, p)| p.channel == "media")
            .map(|(id, _)| id)
            .collect();

        let mut close_reason = String::from("stream_ended");

        loop {
            tokio::select! {
                _ = watchdog.tick() => {
                    let (still_mine, idle_elapsed) = {
                        let s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
                        match s2s.sessions.get(&device) {
                            Some(s) if s.gen == s2s_gen => (true, id::now_ms().saturating_sub(s.last_activity_ms)),
                            _ => (false, 0),
                        }
                    };
                    if !still_mine {
                        return;
                    }
                    // Media (music/story/radio) started on this device from ANY caller
                    // (console, resume, schedule, cerebellum): S2S must yield without
                    // stopping the newly started media.
                    if self
                        .hub
                        .active_plays_for(&device)
                        .iter()
                        .any(|(id, p)| p.channel == "media" && !preexisting_media.contains(id))
                    {
                        close_reason = "media_started".into();
                        break;
                    }
                    if idle_elapsed >= idle_timeout_ms {
                        close_reason = "idle_timeout".into();
                        break;
                    }
                }
                maybe_ev = evt_rx.recv() => {
                    let Some(ev) = maybe_ev else {
                        break;
                    };
                    let still_mine = {
                        let s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
                        s2s.sessions.get(&device).is_some_and(|s| s.gen == s2s_gen)
                    };
                    if !still_mine {
                        return;
                    }
                    let now = id::now_ms();
                    match ev {
                        RealtimeEvent::SessionReady { session_id } => {
                            {
                                let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
                                if let Some(s) = s2s.sessions.get_mut(&device).filter(|s| s.gen == s2s_gen) {
                                    s.state = "active".into();
                                    s.session_id = session_id.clone();
                                    s.last_activity_ms = now;
                                }
                            }
                            self.push_assistant_state(&device, false);
                            self.note("s2s_session_ready", json!({
                                "device": device,
                                "generation": s2s_gen,
                                "session_id": session_id,
                            }));
                        }
                        RealtimeEvent::UserSpeechStarted => {
                            {
                                let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
                                if let Some(s) = s2s.sessions.get_mut(&device).filter(|s| s.gen == s2s_gen) {
                                    s.last_activity_ms = now;
                                }
                            }
                            // Immediate barge-in flush on speaker ALSA (~42 ms)!
                            // Drop any late in-flight deltas from the interrupted response
                            // until the next `AssistantAudioStarted` (or `AssistantAudioDone`).
                            if active_play_id.take().is_some() || self.hub_live(&device).voice {
                                drop_deltas_until_next_start = true;
                                let _ = self.hub.stop_all_plays(&device);
                                play_seq = 0;
                                {
                                    let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
                                    if let Some(s) = s2s.sessions.get_mut(&device).filter(|s| s.gen == s2s_gen) {
                                        s.playback_guard_until_ms = s
                                            .playback_guard_until_ms
                                            .max(now.saturating_add(S2S_POST_STOP_GUARD_MS));
                                    }
                                }
                                // Keep `st.assistant_last` synchronized with hub playback truth;
                                // when the gateway confirms StopReceipt, pump's StopStage handler
                                // immediately calls `push_assistant_state` to emit `"listening"`.
                                self.push_assistant_state(&device, false);
                                self.note("s2s_barge_in_stop", json!({
                                    "device": device,
                                    "generation": s2s_gen,
                                }));
                            }
                        }
                        RealtimeEvent::UserTranscript { text, is_final } => {
                            if is_final && !text.is_empty() {
                                let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
                                if let Some(s) = s2s.sessions.get_mut(&device).filter(|s| s.gen == s2s_gen) {
                                    s.last_activity_ms = now;
                                    s.turns += 1;
                                    s.transcript.push(("user".into(), text.clone()));
                                    if s.transcript.len() > MAX_SUMMARY_TURNS * 2 {
                                        s.transcript.remove(0);
                                    }
                                }
                                drop(s2s);
                                self.note("s2s_user_transcript", json!({
                                    "device": device,
                                    "generation": s2s_gen,
                                    "text": text,
                                }));
                            }
                        }
                        RealtimeEvent::AssistantAudioStarted => {
                            drop_deltas_until_next_start = false;
                            {
                                let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
                                if let Some(s) = s2s.sessions.get_mut(&device).filter(|s| s.gen == s2s_gen) {
                                    s.last_activity_ms = now;
                                }
                            }
                            if let Some(old_id) = active_play_id.take() {
                                let _ = self.hub.play_end(&old_id);
                            }
                            match self.hub.play_begin_ref(
                                &device,
                                "voice",
                                S2S_OUTPUT_SAMPLE_RATE,
                                None,
                                Some(format!("s2s:stream-{s2s_gen}")),
                            ) {
                                Ok(ticket) => {
                                    active_play_id = Some(ticket.play_id);
                                    play_seq = 0;
                                    self.push_assistant_state(&device, false);
                                }
                                Err(e) => {
                                    self.note("s2s_play_error", json!({
                                        "device": device,
                                        "generation": s2s_gen,
                                        "error": e,
                                    }));
                                }
                            }
                        }
                        RealtimeEvent::AssistantAudioDelta { pcm_s16le, sample_rate } => {
                            if drop_deltas_until_next_start {
                                continue;
                            }
                            {
                                let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
                                if let Some(s) = s2s.sessions.get_mut(&device).filter(|s| s.gen == s2s_gen) {
                                    s.last_activity_ms = now;
                                }
                            }
                            if active_play_id.is_none() {
                                if let Ok(ticket) = self.hub.play_begin_ref(
                                    &device,
                                    "voice",
                                    sample_rate,
                                    None,
                                    Some(format!("s2s:stream-{s2s_gen}")),
                                ) {
                                    active_play_id = Some(ticket.play_id);
                                    play_seq = 0;
                                    self.push_assistant_state(&device, false);
                                }
                            }
                            if let Some(pid) = active_play_id.as_ref() {
                                for slice in pcm_s16le.chunks(S2S_PLAY_CHUNK_BYTES) {
                                    if let Err(e) = self.hub.play_chunk(pid, play_seq, slice) {
                                        self.note("s2s_play_chunk_error", json!({
                                            "device": device,
                                            "generation": s2s_gen,
                                            "error": e,
                                        }));
                                        active_play_id = None;
                                        break;
                                    }
                                    play_seq = play_seq.saturating_add(1);
                                }
                            }
                        }
                        RealtimeEvent::AssistantAudioDone => {
                            drop_deltas_until_next_start = false;
                            if let Some(pid) = active_play_id.take() {
                                let _ = self.hub.play_end(&pid);
                                play_seq = 0;
                                // Only arm the post-play ALSA/reverb guard on a
                                // natural completion; a late `done` from a turn
                                // already flushed by `UserSpeechStarted` must
                                // not re-arm a 350 ms guard over user speech.
                                let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
                                if let Some(s) = s2s.sessions.get_mut(&device).filter(|s| s.gen == s2s_gen) {
                                    s.playback_guard_until_ms = s
                                        .playback_guard_until_ms
                                        .max(now.saturating_add(S2S_POST_PLAY_GUARD_MS));
                                }
                            }
                            self.push_assistant_state(&device, false);
                        }
                        RealtimeEvent::AssistantTextDone { text } => {
                            if !text.is_empty() {
                                let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
                                if let Some(s) = s2s.sessions.get_mut(&device).filter(|s| s.gen == s2s_gen) {
                                    s.last_activity_ms = now;
                                    s.transcript.push(("assistant".into(), text.clone()));
                                    if s.transcript.len() > MAX_SUMMARY_TURNS * 2 {
                                        s.transcript.remove(0);
                                    }
                                }
                                drop(s2s);
                                self.note("s2s_assistant_text", json!({
                                    "device": device,
                                    "generation": s2s_gen,
                                    "text": text,
                                }));
                            }
                        }
                        RealtimeEvent::CommandDispatch { call_id, intent } => {
                            {
                                let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
                                if let Some(s) = s2s.sessions.get_mut(&device).filter(|s| s.gen == s2s_gen) {
                                    s.last_activity_ms = now;
                                    s.tool_dispatches += 1;
                                }
                            }
                            self.note("s2s_command_dispatch", json!({
                                "device": device,
                                "generation": s2s_gen,
                                "call_id": call_id,
                                "intent": intent,
                            }));
                            if is_explicit_exit_intent(&intent) {
                                close_reason = "voice_exit".into();
                                break;
                            }
                            // Run cerebellum asynchronously so the audio/event loop never blocks!
                            let pipe = self.clone();
                            let dev = device.clone();
                            tokio::spawn(async move {
                                pipe.execute_cerebellum_command(dev, s2s_gen, call_id, intent).await;
                            });
                        }
                        RealtimeEvent::Error { code, message } => {
                            {
                                let mut s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
                                s2s.last_error.insert(device.clone(), format!("{code}: {message}"));
                            }
                            self.note("s2s_error", json!({
                                "device": device,
                                "generation": s2s_gen,
                                "code": code,
                                "message": message,
                            }));
                        }
                        RealtimeEvent::Closed { reason } => {
                            close_reason = reason;
                            break;
                        }
                    }
                }
            }
        }

        if let Some(pid) = active_play_id.take() {
            let _ = self.hub.play_end(&pid);
        }
        // Only finalize if we are still the active generation (avoid clobbering a newer session).
        let is_still_mine = {
            let s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
            s2s.sessions.get(&device).is_some_and(|s| s.gen == s2s_gen)
        };
        if is_still_mine {
            let stop_audio = close_reason != "media_started";
            self.stop_s2s_session(&device, &close_reason, stop_audio);
        }
    }

    /// Execute one command forwarded by the S2S front-end using `hm-core`'s
    /// deterministic cerebellum (existing Agent + Tools + HA readback + Master Brain).
    async fn execute_cerebellum_command(
        self: Arc<Self>,
        device: String,
        s2s_gen: u64,
        call_id: String,
        intent: String,
    ) {
        let t0 = std::time::Instant::now();
        let outcome = self.run_cerebellum_turn(&device, &intent).await;
        let elapsed_ms = t0.elapsed().as_millis() as u64;

        // Check if cerebellum started music/story/radio playback -> exit S2S cleanly!
        let media_started =
            self.hub_live(&device).media || self.music().is_some_and(|m| m.media_present(&device));
        if media_started {
            self.note(
                "s2s_cerebellum_result",
                json!({
                    "device": device,
                    "generation": s2s_gen,
                    "call_id": call_id,
                    "intent": intent,
                    "elapsed_ms": elapsed_ms,
                    "media_started": true,
                    "result": outcome,
                }),
            );
            // Exit S2S back to half-duplex WITHOUT stopping the newly started media!
            let is_still_mine = crate::lock_or_recover(&self.s2s, "voice.s2s")
                .sessions
                .get(&device)
                .is_some_and(|s| s.gen == s2s_gen);
            if is_still_mine {
                self.stop_s2s_session(&device, "media_started", false);
            }
            return;
        }

        // Generation fence (#11): drop late results if S2S already closed or restarted.
        let tx = {
            let s2s = crate::lock_or_recover(&self.s2s, "voice.s2s");
            s2s.sessions
                .get(&device)
                .filter(|s| s.gen == s2s_gen)
                .map(|s| s.cmd_tx.clone())
        };
        let Some(tx) = tx else {
            self.note(
                "s2s_cerebellum_late_dropped",
                json!({
                    "device": device,
                    "generation": s2s_gen,
                    "call_id": call_id,
                    "intent": intent,
                    "elapsed_ms": elapsed_ms,
                }),
            );
            return;
        };

        self.note(
            "s2s_cerebellum_result",
            json!({
                "device": device,
                "generation": s2s_gen,
                "call_id": call_id,
                "intent": intent,
                "elapsed_ms": elapsed_ms,
                "result": outcome,
            }),
        );
        let _ = tx
            .send(RealtimeCommand::ToolResult {
                call_id,
                text: outcome,
            })
            .await;
    }

    /// Invoke `hm-core`'s deterministic Agent/Tool loop on the device's session
    /// without speaking directly via half-duplex TTS — returns a concise factual
    /// summary for the S2S front-end to relay naturally.
    async fn run_cerebellum_turn(&self, device: &str, intent: &str) -> String {
        // Fast local path for clock/date queries (zero LLM latency).
        if let Some(answer) = crate::tool::time::clock_reply(intent) {
            return answer;
        }

        let mut env = match (self.env_factory)() {
            Ok(env) => env,
            Err(e) => return format!("后台小脑未就绪：{e}"),
        };
        let voice_policy = crate::lock_or_recover(&self.settings, "voice.settings").clone();
        let turn_env = Arc::make_mut(&mut env);
        turn_env.assistant_name = if voice_policy.assistant_name.trim().is_empty() {
            crate::ASSISTANT_NAME.into()
        } else {
            voice_policy.assistant_name.trim().to_owned()
        };
        turn_env.prompt_preferences.assistant_name = voice_policy.assistant_name;
        turn_env.prompt_preferences.persona_prompt = voice_policy.persona_prompt;
        turn_env.prompt_preferences.system_prompt_override = voice_policy.system_prompt_override;

        let sessions = crate::session::SessionStore::new(self.store.clone());
        let session = match sessions.device_session_id(device) {
            Ok(s) => s,
            Err(e) => return format!("无法打开设备会话：{e}"),
        };
        let source = format!("s2s:{device}");
        let cancel = Arc::new(crate::task::CancellationScope::default());
        let cancel_on_timeout = cancel.clone();
        let scope_ctx = crate::working_memory::ScopeContext {
            device_id: Some(device.to_string()),
            room: None,
            person_id: None,
        };
        let lan_exempt = self.hub.is_device_lan_exempt(device);
        let mut stream = crate::agent::run_turn_with_scope_and_wake(
            env,
            Some(session),
            intent.to_string(),
            source,
            crate::agent::prompt::Delivery::Text,
            cancel,
            scope_ctx,
            None,
            lan_exempt,
        );

        let mut facts: Vec<String> = Vec::new();
        let mut final_answer: Option<String> = None;
        let mut error_msg: Option<String> = None;

        let collect = async {
            while let Some(ev) = stream.next().await {
                match ev {
                    AgentEvent::Fact { text } => {
                        let t = text.trim();
                        if !t.is_empty() {
                            facts.push(t.to_string());
                        }
                    }
                    AgentEvent::Answer { text } => {
                        let t = text.trim();
                        if !t.is_empty() {
                            final_answer = Some(t.to_string());
                        }
                    }
                    AgentEvent::Error { message } => {
                        error_msg = Some(message);
                    }
                    AgentEvent::TurnEnd { .. } => break,
                    _ => {}
                }
            }
        };

        if tokio::time::timeout(CEREBELLUM_COMMAND_TIMEOUT, collect)
            .await
            .is_err()
        {
            cancel_on_timeout.cancel();
            return "后台执行超时，请稍后确认设备状态。".into();
        }

        if let Some(ans) = final_answer {
            return ans;
        }
        if !facts.is_empty() {
            return facts.join("；");
        }
        if let Some(err) = error_msg {
            return format!("执行失败：{err}");
        }
        "后台已处理。".into()
    }
}

#[cfg(test)]
mod echo_tests {
    use super::*;

    #[test]
    fn echo_stats_separate_playing_from_idle_and_track_the_longest_speech_run() {
        let mut e = EchoStats::default();
        // idle: quiet room, no speech
        for _ in 0..10 {
            e.record(false, Some(false), -62.0, false, false, false);
        }
        // playing, user silent: the assistant's own echo leaks as 4 consecutive "speech" blocks
        e.record(true, Some(false), -40.0, true, false, false);
        for _ in 0..4 {
            e.record(true, Some(true), -28.0, true, false, false);
        }
        e.record(true, Some(false), -45.0, true, false, false);
        e.record(true, Some(true), -30.0, false, true, false);
        let j = e.to_json();
        assert_eq!(j["idle_blocks"], 10);
        assert_eq!(j["idle_vad_speech_ratio"], 0.0);
        assert_eq!(j["playing_blocks"], 7);
        assert_eq!(j["playing_max_vad_run"], 4, "{j}");
        assert_eq!(j["playing_rms_max_db"], -28.0);
        assert_eq!(j["gated_blocks"], 6);
        assert_eq!(j["double_talk_opens"], 1);
        assert_eq!(j["degraded_blocks"], 0);
        assert!((j["playing_vad_speech_ratio"].as_f64().unwrap() - 5.0 / 7.0).abs() < 1e-3);
        assert!(EchoStats::default().to_json()["playing_rms_avg_db"].is_null());
    }

    #[test]
    fn block_rms_is_dbfs() {
        assert!((block_rms_db(&[16384; 100]) - (-6.02)).abs() < 0.1);
        assert_eq!(block_rms_db(&[]), -120.0);
        assert!(block_rms_db(&[0; 10]) <= -119.0);
    }
}
