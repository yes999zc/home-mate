//! Multimodal Vision (VLM) runtime and `camera_look` tool.
//!
//! Security & privacy guarantees:
//! - HTTP clients use `apply_policy_resolver` (`OutboundPolicy::PublicOrLan`) +
//!   `Policy::none()` redirects + `read_bounded` + per-call `validate_outbound_url`.
//! - `client_prod` (`allow_loopback: false`) and `client_loopback`
//!   (`allow_loopback: true`) are cached separately and selected dynamically via
//!   `store.allows_loopback_public()`.
//! - Captured JPEG frames stay strictly in ephemeral local memory during the
//!   VLM request and are NEVER returned in `ToolResult`, written to SQLite,
//!   written to disk, or logged.

use super::{Availability, SideEffect, Tool, ToolCtx, ToolDescriptor, ToolResult};
use crate::config::{ConfigService, VisionConfig};
use crate::gateway::{
    CameraCaptureError, DeviceHub, CAMERA_CAPABILITY, DEFAULT_CAMERA_CAPTURE_TIMEOUT,
    DEFAULT_CAMERA_MAX_WIDTH, DEFAULT_CAMERA_QUALITY,
};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const MAX_VISION_BODY: usize = 256 * 1024;
pub const MAX_VISION_ANSWER_CHARS: usize = 1_500;
pub const MAX_VISION_QUESTION_CHARS: usize = 400;

pub const VISION_UNCONFIGURED: &str = "VISION_UNCONFIGURED";
pub const VISION_DISABLED: &str = "VISION_DISABLED";
pub const VISION_BAD_ARGS: &str = "VISION_BAD_ARGS";
pub const VISION_NO_DEVICE: &str = "VISION_NO_DEVICE";
pub const VISION_CAPABILITY_MISSING: &str = "VISION_CAPABILITY_MISSING";
pub const VISION_CAPTURE_FAILED: &str = "VISION_CAPTURE_FAILED";
pub const VISION_TIMEOUT: &str = "VISION_TIMEOUT";
pub const VISION_OFFLINE: &str = "VISION_OFFLINE";
pub const VISION_HTTP: &str = "VISION_HTTP";
pub const VISION_RESPONSE_TOO_LARGE: &str = "VISION_RESPONSE_TOO_LARGE";
pub const VISION_PARSE: &str = "VISION_PARSE";
pub const VISION_EMPTY: &str = "VISION_EMPTY";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisionError {
    pub code: &'static str,
    pub detail: String,
    pub retryable: bool,
}

impl VisionError {
    fn new(code: &'static str, detail: impl Into<String>, retryable: bool) -> Self {
        Self {
            code,
            detail: detail.into(),
            retryable,
        }
    }
}

fn is_invisible_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}'
            | '\u{034f}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061c}'
            | '\u{06dd}'
            | '\u{070f}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08e2}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{110bd}'
            | '\u{110cd}'
            | '\u{13430}'..='\u{1343f}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}'
    )
}

fn clean_text(raw: &str) -> String {
    let filtered: String = raw
        .chars()
        .filter(|c| (!c.is_control() || c.is_whitespace()) && !is_invisible_format_char(*c))
        .collect();
    filtered.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn extract_chat_completion_text(body: &[u8]) -> Result<String, VisionError> {
    let v: Value = serde_json::from_slice(body).map_err(|e| {
        VisionError::new(
            VISION_PARSE,
            format!("视觉模型返回了无法解析的 JSON：{e}"),
            false,
        )
    })?;
    let choice0 = v
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first());
    let finish_length = choice0
        .and_then(|c| c.get("finish_reason"))
        .and_then(Value::as_str)
        == Some("length");
    let has_reasoning = choice0
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("reasoning_content"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let content = choice0
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .ok_or_else(|| {
            VisionError::new(
                VISION_PARSE,
                "视觉模型响应缺少 choices[0].message.content",
                false,
            )
        })?;

    let raw = if let Some(s) = content.as_str() {
        s.to_string()
    } else if let Some(parts) = content.as_array() {
        let mut buf = Vec::new();
        for part in parts {
            let is_text = part
                .get("type")
                .and_then(Value::as_str)
                .is_none_or(|t| t == "text" || t == "output_text");
            if is_text {
                if let Some(t) = part.get("text").and_then(Value::as_str) {
                    let trimmed = t.trim();
                    if !trimmed.is_empty() {
                        buf.push(trimmed.to_string());
                    }
                }
            }
        }
        buf.join(" ")
    } else if content.is_null() && finish_length && has_reasoning {
        return Err(VisionError::new(
            VISION_EMPTY,
            "视觉模型思考耗尽了输出上限，建议在「视觉模型」设置中关闭思考模式",
            false,
        ));
    } else {
        return Err(VisionError::new(
            VISION_PARSE,
            "视觉模型响应 content 格式不受支持",
            false,
        ));
    };

    let cleaned = truncate_chars(&clean_text(&raw), MAX_VISION_ANSWER_CHARS);
    if cleaned.is_empty() {
        let detail = if finish_length && has_reasoning {
            "视觉模型思考耗尽了输出上限，建议在「视觉模型」设置中关闭思考模式"
        } else {
            "视觉模型返回了空内容"
        };
        return Err(VisionError::new(VISION_EMPTY, detail, false));
    }
    Ok(cleaned)
}

pub struct VisionRuntime {
    store: Arc<crate::store::Store>,
    hub: Option<Arc<DeviceHub>>,
    client_prod: reqwest::Client,
    client_loopback: reqwest::Client,
}

impl VisionRuntime {
    fn build_client(allow_loopback: bool) -> reqwest::Client {
        crate::tool::http::apply_policy_resolver(
            reqwest::Client::builder(),
            crate::tool::http::OutboundPolicy::PublicOrLan { allow_loopback },
        )
        .connect_timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default()
    }

    pub fn new(store: Arc<crate::store::Store>, hub: Option<Arc<DeviceHub>>) -> Arc<Self> {
        Arc::new(Self {
            store,
            hub,
            client_prod: Self::build_client(false),
            client_loopback: Self::build_client(true),
        })
    }

    #[cfg(test)]
    pub(crate) fn with_clients(
        store: Arc<crate::store::Store>,
        hub: Option<Arc<DeviceHub>>,
        client_prod: reqwest::Client,
        client_loopback: reqwest::Client,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            hub,
            client_prod,
            client_loopback,
        })
    }

    fn client_for(&self, allow_loopback: bool) -> &reqwest::Client {
        if allow_loopback {
            &self.client_loopback
        } else {
            &self.client_prod
        }
    }

    fn snapshot(&self) -> (VisionConfig, Option<String>) {
        let svc = ConfigService::new(self.store.clone());
        let cfg = svc.vision().unwrap_or_default();
        let key = svc.vision_api_key().ok().flatten();
        (cfg, key)
    }

    pub fn availability(&self) -> Availability {
        let (cfg, _) = self.snapshot();
        match cfg.state_word() {
            "ready" => Availability::Ready,
            "disabled" => Availability::Disabled,
            _ => Availability::Unconfigured,
        }
    }

    pub fn chat_completions_url(base_url: &str) -> String {
        let trimmed = base_url.trim().trim_end_matches('/');
        if trimmed.ends_with("/chat/completions") {
            trimmed.to_string()
        } else {
            format!("{trimmed}/chat/completions")
        }
    }

    fn ready_config(&self) -> Result<(VisionConfig, Option<String>), VisionError> {
        let (cfg, key) = self.snapshot();
        match cfg.state_word() {
            "ready" => Ok((cfg, key)),
            "disabled" => Err(VisionError::new(
                VISION_DISABLED,
                "视觉模型服务已关闭",
                false,
            )),
            _ => Err(VisionError::new(
                VISION_UNCONFIGURED,
                "视觉模型服务尚未配置",
                false,
            )),
        }
    }

    fn validate_endpoint(
        &self,
        cfg: &VisionConfig,
        allow_loopback: bool,
    ) -> Result<String, VisionError> {
        let url = Self::chat_completions_url(&cfg.base_url);
        let parsed = crate::tool::http::validate_outbound_url(
            &url,
            crate::tool::http::OutboundPolicy::PublicOrLan { allow_loopback },
        )
        .map_err(|e| {
            VisionError::new(
                VISION_HTTP,
                format!("视觉模型地址被安全策略拒绝：{e}"),
                false,
            )
        })?;
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(VisionError::new(
                VISION_HTTP,
                "视觉模型地址不能包含查询参数或片段",
                false,
            ));
        }
        if !crate::config_delivery::portable_service_url(&cfg.base_url) {
            return Err(VisionError::new(
                VISION_HTTP,
                "视觉模型地址包含非法凭据或片段参数",
                false,
            ));
        }
        Ok(url)
    }

    async fn post_chat_completions(
        &self,
        cfg: &VisionConfig,
        key: Option<&str>,
        url: &str,
        allow_loopback: bool,
        payload: Value,
    ) -> Result<(String, u64), VisionError> {
        let started = Instant::now();
        let mut req = self
            .client_for(allow_loopback)
            .post(url)
            .timeout(Duration::from_secs(cfg.timeout_secs.clamp(2, 60)))
            .header("Accept", "application/json")
            .json(&payload);
        if let Some(k) = key.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.bearer_auth(k);
        }

        let resp = req.send().await.map_err(|e| {
            if e.is_timeout() {
                VisionError::new(VISION_TIMEOUT, "视觉模型请求超时", true)
            } else {
                VisionError::new(VISION_OFFLINE, format!("连不上视觉模型服务：{e}"), true)
            }
        })?;

        let status = resp.status();
        if !status.is_success() {
            let code_u16 = status.as_u16();
            let detail = if status.is_redirection() {
                format!("视觉模型服务返回了重定向（HTTP {code_u16}），已按安全策略拒绝")
            } else {
                match code_u16 {
                    401 | 403 => "视觉模型服务认证失败，请检查 API Key".to_string(),
                    402 => "视觉模型服务余额不足".to_string(),
                    429 => "视觉模型请求过于频繁，请稍后再试".to_string(),
                    _ => format!("视觉模型服务出错了（HTTP {code_u16}）"),
                }
            };
            let retryable = code_u16 == 429 || code_u16 >= 500;
            return Err(VisionError::new(VISION_HTTP, detail, retryable));
        }

        let bytes = crate::tool::http::read_bounded(resp, MAX_VISION_BODY)
            .await
            .map_err(|e| match e {
                crate::tool::http::BodyReadError::TooLarge { .. } => {
                    VisionError::new(VISION_RESPONSE_TOO_LARGE, "视觉模型响应超出大小限制", false)
                }
                crate::tool::http::BodyReadError::Timeout => {
                    VisionError::new(VISION_TIMEOUT, "读取视觉模型响应超时", true)
                }
                crate::tool::http::BodyReadError::PrematureClose(_)
                | crate::tool::http::BodyReadError::Protocol(_) => {
                    VisionError::new(VISION_OFFLINE, "读取视觉模型响应时连接异常", true)
                }
            })?;

        let answer = extract_chat_completion_text(&bytes)?;
        let latency_ms = started.elapsed().as_millis() as u64;
        Ok((answer, latency_ms))
    }

    pub async fn analyze_jpeg(
        &self,
        image_b64: &str,
        question: &str,
    ) -> Result<(String, u64), VisionError> {
        let (cfg, key) = self.ready_config()?;
        let allow_loopback = self.store.allows_loopback_public();
        let url = self.validate_endpoint(&cfg, allow_loopback)?;

        let data_url = format!("data:image/jpeg;base64,{image_b64}");
        let mut payload = json!({
            "model": cfg.model,
            "messages": [
                {
                    "role": "system",
                    "content": "你是家庭智能助手的视觉理解模块。请根据提供的画面，用简洁、客观、准确的中文回答用户的问题，不要编造看不到的细节。"
                },
                {
                    "role": "user",
                    "content": [
                        { "type": "text", "text": question },
                        { "type": "image_url", "image_url": { "url": data_url } }
                    ]
                }
            ],
            "max_tokens": 512,
            "stream": false
        });
        if !cfg.thinking.is_empty() {
            payload["thinking"] = json!({ "type": cfg.thinking });
        }
        self.post_chat_completions(&cfg, key.as_deref(), &url, allow_loopback, payload)
            .await
    }

    /// Lightweight readiness probe for `/api/v0/config/services/vision/test`.
    pub async fn probe(&self) -> Value {
        let started = Instant::now();
        let (cfg, key) = match self.ready_config() {
            Ok(v) => v,
            Err(e) => {
                return json!({
                    "ok": false,
                    "state": match e.code {
                        VISION_DISABLED => "disabled",
                        _ => "unconfigured",
                    },
                    "code": e.code,
                    "detail": e.detail,
                    "http_requests": 0,
                    "latency_ms": started.elapsed().as_millis(),
                });
            }
        };
        let allow_loopback = self.store.allows_loopback_public();
        let url = match self.validate_endpoint(&cfg, allow_loopback) {
            Ok(u) => u,
            Err(e) => {
                return json!({
                    "ok": false,
                    "state": "failed",
                    "code": e.code,
                    "detail": e.detail,
                    "http_requests": 0,
                    "latency_ms": started.elapsed().as_millis(),
                });
            }
        };
        let mut payload = json!({
            "model": cfg.model,
            "messages": [
                { "role": "user", "content": "只回复两个字：正常" }
            ],
            "max_tokens": 64,
            "stream": false
        });
        if !cfg.thinking.is_empty() {
            payload["thinking"] = json!({ "type": cfg.thinking });
        }
        match self
            .post_chat_completions(&cfg, key.as_deref(), &url, allow_loopback, payload)
            .await
        {
            Ok((sample, latency_ms)) => json!({
                "ok": true,
                "state": "ready",
                "detail": format!("视觉模型连接正常：{}", cfg.model),
                "model": cfg.model,
                "sample": sample,
                "http_requests": 1,
                "latency_ms": latency_ms,
            }),
            Err(e) => json!({
                "ok": false,
                "state": "failed",
                "code": e.code,
                "detail": e.detail,
                "model": cfg.model,
                "http_requests": 1,
                "latency_ms": started.elapsed().as_millis(),
            }),
        }
    }
}

pub struct CameraLookTool {
    rt: Arc<VisionRuntime>,
}

impl CameraLookTool {
    pub fn new(rt: Arc<VisionRuntime>) -> Self {
        Self { rt }
    }
}

#[async_trait::async_trait]
impl Tool for CameraLookTool {
    fn descriptor(&self) -> ToolDescriptor {
        let description = if self.rt.availability() == Availability::Ready {
            "通过当前带摄像头设备的眼睛拍一张即时照片并交由视觉模型观察分析（只读；仅内存处理不存盘）"
        } else {
            "通过当前设备的摄像头看一看（视觉模型服务尚未配置或已关闭：不会拍照或发出请求）"
        };
        ToolDescriptor {
            name: "camera_look".into(),
            service: "vision".into(),
            side_effect: SideEffect::Query,
            description: description.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "question": {
                        "type": "string",
                        "description": "想通过摄像头观察并回答的问题（≤400 字）"
                    },
                    "max_width": {
                        "type": "integer",
                        "minimum": 160,
                        "maximum": 1280,
                        "description": "抓拍最大宽度像素（默认 640）"
                    },
                    "quality": {
                        "type": "integer",
                        "minimum": 4,
                        "maximum": 63,
                        "description": "JPEG 压缩质量参数（越小画质越高，默认 12）"
                    }
                },
                "required": ["question"]
            }),
        }
    }

    fn availability(&self) -> Availability {
        self.rt.availability()
    }

    async fn execute(&self, args: Value, ctx: &ToolCtx) -> ToolResult {
        if ctx.is_cancelled() {
            return ToolResult::cancelled();
        }
        if let Err(e) = self.rt.ready_config() {
            return ToolResult::failed(e.code, e.detail, e.retryable);
        }
        let Some(device_id) = ctx
            .authority()
            .and_then(|a| a.physical_device_id())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return ToolResult::failed(
                VISION_NO_DEVICE,
                "当前会话没有绑定带摄像头的实体设备",
                false,
            );
        };
        let Some(hub) = self.rt.hub.as_ref() else {
            return ToolResult::failed(VISION_NO_DEVICE, "设备网关不可用", false);
        };
        if !hub.device_online_with_cap(device_id, CAMERA_CAPABILITY) {
            return ToolResult::failed(
                VISION_CAPABILITY_MISSING,
                format!("设备 '{device_id}' 不在线或不支持摄像头能力"),
                false,
            );
        }
        let Some(question) = args
            .get("question")
            .and_then(Value::as_str)
            .map(clean_text)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(&s, MAX_VISION_QUESTION_CHARS))
        else {
            return ToolResult::failed(VISION_BAD_ARGS, "缺少观察问题 question", false);
        };
        let max_width = args
            .get("max_width")
            .and_then(Value::as_u64)
            .unwrap_or(u64::from(DEFAULT_CAMERA_MAX_WIDTH))
            .clamp(160, 1280) as u32;
        let quality = args
            .get("quality")
            .and_then(Value::as_u64)
            .unwrap_or(u64::from(DEFAULT_CAMERA_QUALITY))
            .clamp(4, 63) as u8;

        let frame = match hub
            .request_camera_capture(
                device_id,
                max_width,
                quality,
                DEFAULT_CAMERA_CAPTURE_TIMEOUT,
            )
            .await
        {
            Ok(f) => f,
            Err(e) => {
                let (code, retryable) = match &e {
                    CameraCaptureError::Timeout(_) => (VISION_TIMEOUT, true),
                    CameraCaptureError::Offline(_) => (VISION_OFFLINE, true),
                    CameraCaptureError::UnknownDevice(_) | CameraCaptureError::Unsupported(_) => {
                        (VISION_CAPABILITY_MISSING, false)
                    }
                    CameraCaptureError::TooManyPending => (VISION_CAPTURE_FAILED, true),
                    CameraCaptureError::Transport(_)
                    | CameraCaptureError::DeviceFailed(_)
                    | CameraCaptureError::InvalidFrame(_) => (VISION_CAPTURE_FAILED, false),
                };
                return ToolResult::failed(code, e.to_string(), retryable);
            }
        };

        if ctx.is_cancelled() {
            return ToolResult::cancelled();
        }

        // `frame.image_b64` stays strictly in ephemeral local memory during the
        // VLM request and is dropped when `frame` goes out of scope.
        let (width, height) = (frame.width, frame.height);
        let analyze_res = self.rt.analyze_jpeg(&frame.image_b64, &question).await;
        drop(frame);

        match analyze_res {
            Ok((description, latency_ms)) => ToolResult::observed_ok(json!({
                "description": description,
                "device": device_id,
                "width": width,
                "height": height,
                "latency_ms": latency_ms,
            })),
            Err(e) => ToolResult::failed(e.code, e.detail, e.retryable),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::http::{OutboundPolicy, PolicyDnsResolver};
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::{Json, Router};
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    #[derive(Clone, Copy)]
    enum MockVlmMode {
        OkString,
        OkArrayParts,
        Unauthorized,
        Http500,
        BadJson,
        EmptyContent,
        TooLarge,
        Redirect,
        Slow,
    }

    struct MockVlmState {
        mode: MockVlmMode,
        requests: AtomicUsize,
        redirect_hits: AtomicUsize,
        last_auth: std::sync::Mutex<Option<String>>,
        last_body: std::sync::Mutex<Option<Value>>,
    }

    async fn spawn_mock_vlm(mode: MockVlmMode) -> (String, Arc<MockVlmState>) {
        let st = Arc::new(MockVlmState {
            mode,
            requests: AtomicUsize::new(0),
            redirect_hits: AtomicUsize::new(0),
            last_auth: std::sync::Mutex::new(None),
            last_body: std::sync::Mutex::new(None),
        });
        let app = Router::new()
            .route(
                "/v1/chat/completions",
                post(
                    |State(s): State<Arc<MockVlmState>>,
                     headers: axum::http::HeaderMap,
                     Json(body): Json<Value>| async move {
                        s.requests.fetch_add(1, Ordering::SeqCst);
                        *s.last_auth.lock().unwrap() = headers
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        *s.last_body.lock().unwrap() = Some(body);
                        match s.mode {
                            MockVlmMode::OkString => (
                                StatusCode::OK,
                                Json(json!({
                                    "choices": [{ "message": { "content": "桌上放着一只白色马克杯。\u{202e}" } }]
                                })),
                            )
                                .into_response(),
                            MockVlmMode::OkArrayParts => (
                                StatusCode::OK,
                                Json(json!({
                                    "choices": [{
                                        "message": {
                                            "content": [
                                                { "type": "text", "text": "房间灯光偏暖，" },
                                                { "type": "text", "text": "窗帘拉着。" }
                                            ]
                                        }
                                    }]
                                })),
                            )
                                .into_response(),
                            MockVlmMode::Unauthorized => {
                                (StatusCode::UNAUTHORIZED, Json(json!({ "error": "bad key" })))
                                    .into_response()
                            }
                            MockVlmMode::Http500 => (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({ "error": "boom" })),
                            )
                                .into_response(),
                            MockVlmMode::BadJson => {
                                (StatusCode::OK, "<html>not-json</html>").into_response()
                            }
                            MockVlmMode::EmptyContent => (
                                StatusCode::OK,
                                Json(json!({ "choices": [{ "message": { "content": "   " } }] })),
                            )
                                .into_response(),
                            MockVlmMode::TooLarge => {
                                (StatusCode::OK, "x".repeat(MAX_VISION_BODY + 128)).into_response()
                            }
                            MockVlmMode::Redirect => (
                                StatusCode::FOUND,
                                [(axum::http::header::LOCATION, "/elsewhere")],
                                "",
                            )
                                .into_response(),
                            MockVlmMode::Slow => {
                                tokio::time::sleep(Duration::from_secs(3)).await;
                                (StatusCode::OK, Json(json!({ "choices": [] }))).into_response()
                            }
                        }
                    },
                ),
            )
            .route(
                "/elsewhere",
                post(|State(s): State<Arc<MockVlmState>>| async move {
                    s.redirect_hits.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, "should never be reached")
                })
                .get(|State(s): State<Arc<MockVlmState>>| async move {
                    s.redirect_hits.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, "should never be reached")
                }),
            )
            .with_state(st.clone());

        use axum::response::IntoResponse;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://127.0.0.1:{}/v1", addr.port()), st)
    }

    struct StaticDns(Vec<SocketAddr>);
    impl reqwest::dns::Resolve for StaticDns {
        fn resolve(&self, _name: reqwest::dns::Name) -> reqwest::dns::Resolving {
            let addrs = self.0.clone();
            Box::pin(async move {
                Ok(Box::new(addrs.into_iter()) as Box<dyn Iterator<Item = SocketAddr> + Send>)
            })
        }
    }

    #[tokio::test]
    async fn vision_runtime_handles_success_errors_and_no_redirects() {
        let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
        let rt = VisionRuntime::new(store.clone(), None);
        // Simulate tests that enable loopback AFTER constructing runtime.
        store.allow_loopback_public_for_test();

        assert_eq!(rt.availability(), Availability::Unconfigured);
        assert_eq!(rt.probe().await["http_requests"], 0);

        let (url, st_ok) = spawn_mock_vlm(MockVlmMode::OkString).await;
        let cfg_svc = ConfigService::new(store.clone());
        cfg_svc
            .save_vision(
                VisionConfig {
                    enabled: true,
                    base_url: url,
                    model: "qwen2.5-vl".into(),
                    timeout_secs: 5,
                    thinking: "disabled".into(),
                },
                Some("sk-test-vlm"),
                "test",
            )
            .unwrap();
        assert_eq!(rt.availability(), Availability::Ready);

        let (ans, _) = rt.analyze_jpeg("QUJD", "桌上有什么？").await.unwrap();
        assert_eq!(ans, "桌上放着一只白色马克杯。");
        assert!(!ans.contains('\u{202e}'));
        assert_eq!(
            st_ok.last_auth.lock().unwrap().as_deref(),
            Some("Bearer sk-test-vlm")
        );
        let body = st_ok.last_body.lock().unwrap().clone().unwrap();
        assert_eq!(
            body["messages"][1]["content"][1]["image_url"]["url"],
            "data:image/jpeg;base64,QUJD"
        );
        assert_eq!(body["thinking"]["type"], "disabled");

        // Probe must also forward `thinking: {"type":"disabled"}` and use max_tokens >= 64.
        let probe_res = rt.probe().await;
        assert_eq!(probe_res["ok"], true);
        let probe_body = st_ok.last_body.lock().unwrap().clone().unwrap();
        assert_eq!(probe_body["thinking"]["type"], "disabled");
        assert_eq!(probe_body["max_tokens"], 64);

        // Array content parts + keyless local VLM + empty thinking omits `thinking` key
        let (url_parts, st_parts) = spawn_mock_vlm(MockVlmMode::OkArrayParts).await;
        cfg_svc
            .save_vision(
                VisionConfig {
                    enabled: true,
                    base_url: url_parts,
                    model: "local-vlm".into(),
                    timeout_secs: 5,
                    thinking: String::new(),
                },
                Some(""),
                "test",
            )
            .unwrap();
        let (ans_parts, _) = rt.analyze_jpeg("QUJD", "环境如何？").await.unwrap();
        assert_eq!(ans_parts, "房间灯光偏暖， 窗帘拉着。");
        assert_eq!(*st_parts.last_auth.lock().unwrap(), None);
        let body_parts = st_parts.last_body.lock().unwrap().clone().unwrap();
        assert!(
            body_parts.get("thinking").is_none(),
            "empty thinking must omit thinking field for strict OpenAI endpoints"
        );
        let probe_parts = rt.probe().await;
        assert_eq!(probe_parts["ok"], true);
        assert!(st_parts
            .last_body
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .get("thinking")
            .is_none());

        // Redirect must NEVER be followed (Policy::none())
        let (url_redir, st_redir) = spawn_mock_vlm(MockVlmMode::Redirect).await;
        cfg_svc
            .save_vision(
                VisionConfig {
                    enabled: true,
                    base_url: url_redir,
                    model: "m".into(),
                    timeout_secs: 5,
                    thinking: "disabled".into(),
                },
                None,
                "test",
            )
            .unwrap();
        let err = rt.analyze_jpeg("QUJD", "看看").await.unwrap_err();
        assert_eq!(err.code, VISION_HTTP);
        assert_eq!(st_redir.redirect_hits.load(Ordering::SeqCst), 0);

        // TooLarge / Unauthorized / Http500 / BadJson / EmptyContent / Timeout
        for (mode, expected_code) in [
            (MockVlmMode::TooLarge, VISION_RESPONSE_TOO_LARGE),
            (MockVlmMode::Unauthorized, VISION_HTTP),
            (MockVlmMode::Http500, VISION_HTTP),
            (MockVlmMode::BadJson, VISION_PARSE),
            (MockVlmMode::EmptyContent, VISION_EMPTY),
            (MockVlmMode::Slow, VISION_TIMEOUT),
        ] {
            let (u, _) = spawn_mock_vlm(mode).await;
            cfg_svc
                .save_vision(
                    VisionConfig {
                        enabled: true,
                        base_url: u,
                        model: "m".into(),
                        timeout_secs: 2,
                        thinking: "disabled".into(),
                    },
                    None,
                    "test",
                )
                .unwrap();
            let err = rt.analyze_jpeg("QUJD", "看看").await.unwrap_err();
            assert_eq!(err.code, expected_code);
        }

        // Reasoning-exhausted empty/null content returns VISION_EMPTY with actionable hint.
        for exhausted in [
            br#"{"choices":[{"finish_reason":"length","message":{"content":"","reasoning_content":"let me think..."}}]}"#.as_slice(),
            br#"{"choices":[{"finish_reason":"length","message":{"content":null,"reasoning_content":"let me think..."}}]}"#.as_slice(),
        ] {
            let err_exhausted = extract_chat_completion_text(exhausted).unwrap_err();
            assert_eq!(err_exhausted.code, VISION_EMPTY);
            assert!(err_exhausted.detail.contains("思考"));
        }
        // Unexpected null content without finish_reason=="length" + reasoning_content stays VISION_PARSE.
        let unexpected_null =
            br#"{"choices":[{"finish_reason":"stop","message":{"content":null}}]}"#;
        assert_eq!(
            extract_chat_completion_text(unexpected_null)
                .unwrap_err()
                .code,
            VISION_PARSE
        );
    }

    #[tokio::test]
    async fn dns_rebinding_to_metadata_or_loopback_is_blocked_by_policy_resolver() {
        let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
        let cfg_svc = ConfigService::new(store.clone());
        cfg_svc
            .save_vision(
                VisionConfig {
                    enabled: true,
                    base_url: "https://evil-rebind.example.com/v1".into(),
                    model: "m".into(),
                    timeout_secs: 2,
                    thinking: "disabled".into(),
                },
                None,
                "test",
            )
            .unwrap();

        let rebind_meta = PolicyDnsResolver::with_resolver(
            OutboundPolicy::PublicOrLan {
                allow_loopback: true,
            },
            Arc::new(StaticDns(vec!["169.254.169.254:443".parse().unwrap()])),
        );
        let client_meta = reqwest::Client::builder()
            .dns_resolver(Arc::new(rebind_meta))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();

        let rebind_loopback = PolicyDnsResolver::with_resolver(
            OutboundPolicy::PublicOrLan {
                allow_loopback: false,
            },
            Arc::new(StaticDns(vec!["127.0.0.1:443".parse().unwrap()])),
        );
        let client_prod = reqwest::Client::builder()
            .dns_resolver(Arc::new(rebind_loopback))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();

        let rt = VisionRuntime::with_clients(store.clone(), None, client_prod, client_meta);
        // With allow_loopback = false -> blocked on 127.0.0.1 DNS rebind
        let err = rt.analyze_jpeg("QUJD", "看看").await.unwrap_err();
        assert_eq!(err.code, VISION_OFFLINE);
        assert!(err.detail.contains("error") || err.detail.contains("连不上"));

        // With allow_loopback = true -> still blocked on 169.254.169.254 DNS rebind
        store.allow_loopback_public_for_test();
        let err = rt.analyze_jpeg("QUJD", "看看").await.unwrap_err();
        assert_eq!(err.code, VISION_OFFLINE);
    }

    #[tokio::test]
    async fn clean_text_strips_cf_invisibles_control_and_bidi_before_collapse() {
        assert_eq!(clean_text("\u{202e} \u{0007} \u{2066}"), "");
        assert_eq!(clean_text("\u{200b}"), "");
        assert_eq!(
            clean_text("\u{200b} \u{200c} \u{200d} \u{feff} \u{200e} \u{200f} \u{2060}"),
            ""
        );
        assert_eq!(
            clean_text("\u{00ad}\u{034f}\u{061c}\u{2060}\u{2061}\u{2062}\u{2063}\u{2064}"),
            ""
        );
        assert_eq!(clean_text("\u{e0041}\u{e0042}\u{0600}"), "");
        assert_eq!(
            clean_text(
                "\u{0605}\u{06dd}\u{070f}\u{0890}\u{0891}\u{08e2}\u{180e}\u{206a}\u{206f}\u{fff9}\u{fffb}\u{110bd}\u{110cd}\u{13430}\u{1343f}\u{1bca0}\u{1bca3}\u{1d173}\u{1d17a}\u{e0001}\u{e0020}\u{e007f}"
            ),
            ""
        );
        assert_eq!(clean_text("a\nb\tc"), "a b c");
        assert_eq!(clean_text("foo \u{0007} bar"), "foo bar");
        assert_eq!(clean_text("foo \u{200b} bar\u{feff}"), "foo bar");
        assert_eq!(clean_text("desk\u{e0041}lamp\u{0600}"), "desklamp");

        for body_val in [
            json!({ "choices": [{ "message": { "content": "\u{202e} \u{0007} \u{2066}" } }] }),
            json!({ "choices": [{ "message": { "content": "\u{200b}\u{200e}\u{feff}" } }] }),
            json!({ "choices": [{ "message": { "content": "\u{e0041}\u{e0042}\u{0600}" } }] }),
            json!({
                "choices": [{
                    "message": {
                        "content": [{ "type": "text", "text": "\u{00ad}\u{034f}\u{2060}" }]
                    }
                }]
            }),
        ] {
            let body = serde_json::to_vec(&body_val).unwrap();
            let err = extract_chat_completion_text(&body).unwrap_err();
            assert_eq!(err.code, VISION_EMPTY);
        }

        // Question consisting only of control/bidi/Cf + whitespace fails VISION_BAD_ARGS
        // with zero gateway CameraCapture frames and zero VLM HTTP calls.
        let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
        store.allow_loopback_public_for_test();
        let vlm_hits = Arc::new(AtomicUsize::new(0));
        let vlm_hits_srv = vlm_hits.clone();
        let vlm_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let vlm_addr = vlm_listener.local_addr().unwrap();
        let vlm_app = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(move || {
                let hits = vlm_hits_srv.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::OK
                }
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(vlm_listener, vlm_app).await;
        });

        let cfg_svc = ConfigService::new(store.clone());
        cfg_svc
            .save_vision(
                VisionConfig {
                    enabled: true,
                    base_url: format!("http://{vlm_addr}/v1"),
                    model: "gpt-4o-mini".into(),
                    timeout_secs: 10,
                    thinking: "disabled".into(),
                },
                None,
                "test",
            )
            .unwrap();
        let hub = DeviceHub::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hub_srv = hub.clone();
        tokio::spawn(async move {
            if let Ok((stream, peer)) = listener.accept().await {
                let _ = hub_srv.serve_connection_from(stream, Some(peer)).await;
            }
        });
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (rd, mut wr) = stream.into_split();
        let mut reader = BufReader::new(rd);
        let hello = crate::gateway::GatewayFrame::Hello {
            protocol: crate::DEVICE_PROTOCOL_VERSION,
            min_protocol: crate::DEVICE_PROTOCOL_VERSION,
            supported_versions: vec![crate::DEVICE_PROTOCOL_VERSION],
            gateway: "gw-test".into(),
            gateway_version: "0.1.0".into(),
            devices: vec![crate::gateway::HelloDevice {
                stable_id: "cam-1".into(),
                model: "esp32s3-box".into(),
                firmware: None,
                capabilities: vec![CAMERA_CAPABILITY.into()],
                audio_profile: "default".into(),
                wifi_ssid: None,
                default_kws_threshold: None,
                default_kws_score: None,
            }],
            aec_tail_ms: None,
            profile_version: None,
            auth_token: None,
        };
        let mut wire = serde_json::to_string(&hello).unwrap();
        wire.push('\n');
        wr.write_all(wire.as_bytes()).await.unwrap();
        let mut ack = String::new();
        reader.read_line(&mut ack).await.unwrap();
        assert!(ack.contains("hello_ack"));
        let mut ts = String::new();
        reader.read_line(&mut ts).await.unwrap();
        assert!(ts.contains("time_set"));

        let rt = VisionRuntime::new(store.clone(), Some(hub));
        let tool = CameraLookTool::new(rt);
        let auth = crate::execution::Authority::internal(
            store,
            crate::working_memory::ScopeContext {
                device_id: Some("cam-1".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let ctx = ToolCtx::new(
            "t1",
            "c1",
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
        .with_provenance(Some("cam-1".into()), None)
        .with_authority(auth);
        for bad_q in [
            "\u{202e} \u{0007} \u{2066}",
            "\u{200b}\u{200e}\u{feff}",
            "\u{00ad}\u{034f}\u{061c}\u{2060}\u{2064}",
            "\u{e0041}\u{e0042}\u{0600}",
            "\u{e0001}\u{fff9}\u{110bd}\u{13430}\u{1bca0}\u{1d173}",
        ] {
            let res = tool.execute(json!({ "question": bad_q }), &ctx).await;
            assert_eq!(res.status, super::super::ToolStatus::Failed);
            assert_eq!(
                res.error.as_ref().map(|e| e.code.as_str()),
                Some(VISION_BAD_ARGS)
            );
        }
        assert_eq!(vlm_hits.load(Ordering::SeqCst), 0);
        // Confirm zero CameraCapture frames were queued onto the gateway socket.
        let no_frame = tokio::time::timeout(
            Duration::from_millis(50),
            reader.read_line(&mut String::new()),
        )
        .await;
        assert!(no_frame.is_err(), "expected zero gateway frames");
    }

    #[tokio::test]
    async fn validate_endpoint_rejects_query_and_fragment_urls() {
        let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
        let rt = VisionRuntime::new(store.clone(), None);
        for bad_url in [
            "https://api.openai.com/v1?foo=bar",
            "https://api.openai.com/v1?",
            "https://api.openai.com/v1#frag",
        ] {
            let cfg = VisionConfig {
                enabled: true,
                base_url: bad_url.into(),
                model: "gpt-4o-mini".into(),
                timeout_secs: 10,
                thinking: "disabled".into(),
            };
            let err = rt.validate_endpoint(&cfg, false).unwrap_err();
            assert_eq!(err.code, VISION_HTTP, "expected VISION_HTTP for {bad_url}");
        }
    }
}
