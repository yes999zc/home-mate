use super::*;

#[derive(Deserialize)]
pub(in crate::api) struct DlnaPut {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    name_prefix: Option<String>,
}

fn dlna_response(state: &AppState, st: crate::config::DlnaStatus) -> Value {
    json!({
        "enabled": st.enabled,
        "name_prefix": st.name_prefix,
        "revision": st.revision,
        "runtime": state.dlna.runtime_snapshot(state),
    })
}

pub(in crate::api) async fn config_dlna_get(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let st = state.config.dlna_status().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(dlna_response(&state, st)))
}

pub(in crate::api) async fn config_dlna_put(
    State(state): State<Arc<AppState>>,
    Json(body): Json<DlnaPut>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let existing = state.config.dlna().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
    })?;
    let cfg = crate::config::DlnaConfig {
        enabled: body.enabled.unwrap_or(existing.enabled),
        name_prefix: body.name_prefix.unwrap_or(existing.name_prefix),
    };
    let st = state
        .config
        .save_dlna(cfg, "console")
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
    state.dlna.reconcile_config();
    Ok(Json(dlna_response(&state, st)))
}
