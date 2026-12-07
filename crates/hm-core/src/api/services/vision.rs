use super::*;

#[derive(Deserialize)]
pub(in crate::api) struct VisionPut {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    thinking: Option<String>,
    /// Write-only Vault secret (`vision.api_key`):
    /// `None` preserves existing key, `Some("")`/whitespace clears, `Some(k)` replaces.
    #[serde(default)]
    api_key: Option<String>,
}

pub(in crate::api) async fn config_vision_get(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    state.config.vision_status().map(Json).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
    })
}

pub(in crate::api) async fn config_vision_put(
    State(state): State<Arc<AppState>>,
    Json(body): Json<VisionPut>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let tools_before = service_fingerprint(&state);
    let existing = state.config.vision().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
    })?;
    let cfg = crate::config::VisionConfig {
        enabled: body.enabled.unwrap_or(existing.enabled),
        base_url: body.base_url.unwrap_or(existing.base_url),
        model: body.model.unwrap_or(existing.model),
        timeout_secs: body.timeout_secs.unwrap_or(existing.timeout_secs),
        thinking: body.thinking.unwrap_or(existing.thinking),
    };
    let status = state
        .config
        .save_vision(cfg, body.api_key.as_deref(), "console")
        .map_err(|e| match e {
            crate::config::ConfigError::Store(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": err.to_string() })),
            ),
            other => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": other.to_string() })),
            ),
        })?;
    reset_device_history_if_capabilities_changed(&state, tools_before);
    Ok(Json(status))
}

pub(in crate::api) async fn config_vision_test(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.vision.probe().await)
}
