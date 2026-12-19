use super::*;

#[derive(Deserialize)]
pub(in crate::api) struct SendspinPut {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    server_url: Option<String>,
    #[serde(default)]
    friendly_name: Option<String>,
    #[serde(default)]
    target_device: Option<String>,
    #[serde(default)]
    unpaired_access: Option<bool>,
    #[serde(default)]
    output_delay_ms: Option<u32>,
    /// Optional write-only PSK/pairing token (`Some("")` clears; `None` keeps
    /// existing unless `server_url` origin changed or `server_url` was cleared).
    #[serde(default)]
    psk: Option<String>,
}

fn sendspin_response(state: &AppState, st: crate::config::SendspinStatus) -> Value {
    json!({
        "enabled": st.enabled,
        "server_url": st.server_url,
        "server_host": st.server_host,
        "friendly_name": st.friendly_name,
        "target_device": st.target_device,
        "unpaired_access": st.unpaired_access,
        "output_delay_ms": st.output_delay_ms,
        "psk_set": st.psk_set,
        "revision": st.revision,
        "runtime": state.sendspin.runtime_snapshot(state),
    })
}

pub(in crate::api) async fn config_sendspin_get(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let st = state.config.sendspin_status().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(sendspin_response(&state, st)))
}

pub(in crate::api) async fn config_sendspin_status(
    State(state): State<Arc<AppState>>,
) -> Json<Value> {
    Json(state.sendspin.runtime_snapshot(&state))
}

pub(in crate::api) async fn config_sendspin_put(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SendspinPut>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let existing = state.config.sendspin().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
    })?;
    let cfg = crate::config::SendspinConfig {
        enabled: body.enabled.unwrap_or(existing.enabled),
        server_url: body.server_url.unwrap_or(existing.server_url),
        friendly_name: body.friendly_name.unwrap_or(existing.friendly_name),
        target_device: body.target_device.unwrap_or(existing.target_device),
        unpaired_access: body.unpaired_access.unwrap_or(existing.unpaired_access),
        output_delay_ms: body.output_delay_ms.unwrap_or(existing.output_delay_ms),
    };
    let core_http_port = state.sendspin.http_port();
    let st = state
        .config
        .save_sendspin_with_port(cfg, body.psk.as_deref(), "console", core_http_port)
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
    state.sendspin.reconcile_config();
    Ok(Json(sendspin_response(&state, st)))
}
