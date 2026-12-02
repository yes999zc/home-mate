//! Full-duplex Speech-to-Speech (S2S) realtime provider abstraction.
//!
//! Architecture ("Two Conversation Ports + One Cerebellum Hub"):
//! - Half-duplex port (default): `hm-core` cascaded ASR -> LLM -> TTS.
//! - Full-duplex port (on-demand chat mode): S2S model handles natural
//!   continuous audio conversation, interruptions, and prosody, while exposing
//!   only ONE bridge tool (`dispatch_home_command`) that forwards any actionable
//!   user intent back into `hm-core`'s deterministic cerebellum & Master Brain.

mod local;
mod volc;

use crate::config::{RealtimeConfig, RealtimeProviderKind};
use tokio::sync::mpsc;

pub const CEREBELLUM_TOOL_NAME: &str = "dispatch_home_command";
pub const S2S_INPUT_SAMPLE_RATE: u32 = 16_000;
pub const S2S_OUTPUT_SAMPLE_RATE: u32 = 24_000;
/// 20 ms @ 16 kHz mono s16le = 320 samples = 640 bytes.
pub const S2S_FRAME_SAMPLES: usize = 320;
pub const S2S_FRAME_BYTES: usize = S2S_FRAME_SAMPLES * 2;

/// Normalized events emitted by any S2S realtime provider back to `VoicePipeline`.
#[derive(Debug)]
pub enum RealtimeEvent {
    SessionReady {
        session_id: String,
    },
    /// Provider detected the user started speaking (barge-in): flush local speaker immediately.
    UserSpeechStarted,
    UserTranscript {
        text: String,
        is_final: bool,
    },
    AssistantAudioStarted,
    /// Raw little-endian signed 16-bit mono PCM bytes.
    AssistantAudioDelta {
        pcm_s16le: Vec<u8>,
        sample_rate: u32,
    },
    AssistantAudioDone,
    AssistantTextDone {
        text: String,
    },
    /// Front S2S asks the `hm-core` cerebellum to execute a real household/device command.
    CommandDispatch {
        call_id: String,
        intent: String,
    },
    Error {
        code: String,
        message: String,
    },
    Closed {
        reason: String,
    },
}

/// Commands sent from `VoicePipeline` into the active S2S provider session.
#[derive(Debug)]
pub enum RealtimeCommand {
    /// Post-AEC 16 kHz mono PCM samples from the speaker gateway.
    Audio16k(Vec<i16>),
    /// Echo-gated playback window: clear any buffered upstream PCM immediately
    /// so the 20 ms pacer emits pure silence with zero FIFO latency buildup.
    GateSilence,
    /// Hardware mute state changed (keeps upstream keep-alive healthy).
    MuteChanged(bool),
    /// Factual execution readback from the `hm-core` cerebellum.
    ToolResult { call_id: String, text: String },
    /// Cleanly terminate the S2S session.
    Close,
}

#[derive(Debug, Clone)]
pub struct RealtimeSessionParams {
    pub config: RealtimeConfig,
    pub api_key: Option<String>,
    pub instructions: String,
}

/// Build concise default instructions for the S2S front-end so it chats
/// naturally while delegating every real-world action to `hm-core`'s cerebellum.
pub fn build_default_instructions(
    assistant_name: &str,
    room: &str,
    custom_instructions: &str,
    recent_context: &str,
) -> String {
    let name = if assistant_name.trim().is_empty() {
        "小瑞"
    } else {
        assistant_name.trim()
    };
    let room_clause = if room.trim().is_empty() {
        String::new()
    } else {
        format!("你当前在「{}」。", room.trim())
    };
    let mut base = if !custom_instructions.trim().is_empty() {
        custom_instructions.trim().to_string()
    } else {
        format!(
            "你是家庭伙伴「{name}」，正在与用户进行自然轻松的全双工语音聊天。{room_clause}\
             回答简洁口语化，像面对面聊天一样自然，每次回复尽量不超过两三句话，方便用户随时插话。"
        )
    };
    base.push_str(
        "\n\n【当前对话模式】\
         \n你当前正处于「全双工实时语音聊天模式」，支持随时自然插话打断；若用户问「现在是全双工还是半双工 / 当前什么模式」，直接如实回答当前已是全双工实时语音聊天模式，并可提示说「退下吧」或「切回半双工」即可退出。\
         \n\n【重要执行规则】\
         \n1. 你只负责聊天、理解用户想办的事、转发给后台小脑，并把后台返回的真实结果自然地告诉用户。\
         \n2. 凡是涉及控制家电/灯光/空调/窗帘、查询设备状态、设置提醒/闹钟、播放音乐/故事/电台、查询天气/新闻、切回半双工/退出聊天、或需要委派主脑执行的复杂任务，必须调用 dispatch_home_command 工具，绝对不要自己编造已执行或设备状态。\
         \n3. 如果只是闲聊、问答、探讨想法，直接自然聊天回复，不需要调用工具。\
         \n4. 收到工具返回的真实结果后，用简短自然的一句话转告用户。",
    );
    if !recent_context.trim().is_empty() {
        base.push_str("\n\n【最近对话背景（供衔接上下文）】\n");
        base.push_str(recent_context.trim());
    }
    base
}

/// Build the single-tool Cerebellum dispatch schema shared by all providers.
pub fn cerebellum_tool_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "function",
        "name": CEREBELLUM_TOOL_NAME,
        "description": "将用户的家居控制、设备查询、提醒闹钟、音乐故事播放、退出聊天模式或复杂主脑任务转发给后台小脑执行，并获取真实执行回执。",
        "parameters": {
            "type": "object",
            "properties": {
                "intent": {
                    "type": "string",
                    "description": "用户明确的指令内容（保留房间、设备、动作和具体参数）"
                }
            },
            "required": ["intent"]
        }
    })
}

/// Spawn a live S2S realtime session and return `(command_tx, event_rx)`.
pub fn spawn_session(
    params: RealtimeSessionParams,
) -> (mpsc::Sender<RealtimeCommand>, mpsc::Receiver<RealtimeEvent>) {
    let (cmd_tx, cmd_rx) = mpsc::channel(64);
    let (evt_tx, evt_rx) = mpsc::channel(128);
    tokio::spawn(async move {
        match params.config.provider {
            RealtimeProviderKind::Volc => volc::run_session(params, cmd_rx, evt_tx).await,
            RealtimeProviderKind::Local => local::run_session(params, cmd_rx, evt_tx).await,
        }
    });
    (cmd_tx, evt_rx)
}

/// Lightweight connectivity & auth health check (creates & immediately closes a session).
pub async fn test_connection(config: &RealtimeConfig, api_key: Option<&str>) -> serde_json::Value {
    match config.provider {
        RealtimeProviderKind::Volc => volc::test_connection(config, api_key).await,
        RealtimeProviderKind::Local => local::test_connection(config, api_key).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_instructions_include_cerebellum_rule_and_context() {
        let text = build_default_instructions("小瑞", "儿童房", "", "用户：明天去杭州");
        assert!(text.contains("小瑞"));
        assert!(text.contains("儿童房"));
        assert!(text.contains(CEREBELLUM_TOOL_NAME));
        assert!(text.contains("明天去杭州"));
    }

    #[test]
    fn cerebellum_tool_schema_has_single_intent_param() {
        let s = cerebellum_tool_schema();
        assert_eq!(s["name"], CEREBELLUM_TOOL_NAME);
        assert_eq!(s["parameters"]["required"][0], "intent");
    }
}
