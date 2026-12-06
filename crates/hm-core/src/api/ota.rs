//! Management API for the console-driven OTA loop (contract v0.36): channel
//! config + check/fetch, artifact upload, per-device apply/status, and the
//! one-time APK download the gateway fetches from the core's HTTP server.
//! Same bearer gate as every other `/api/v0` path; `/ota/file/{token}` is
//! token-authenticated by design (the gateway has no household token).

use super::AppState;
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::Arc;

use crate::ota::{OtaApplyError, OTA_MAX_ARTIFACT_BYTES};

/// Upload body cap for one artifact (mirrors the validation limit).
pub(super) const OTA_UPLOAD_MAX_BYTES: usize = OTA_MAX_ARTIFACT_BYTES as usize;

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/v0/ota/channel",
            get(ota_channel_get).put(ota_channel_put),
        )
        .route("/api/v0/ota/channel/check", post(ota_channel_check))
        .route("/api/v0/ota/channel/fetch", post(ota_channel_fetch))
        .route(
            "/api/v0/ota/artifacts",
            post(ota_artifacts_upload).layer(axum::extract::DefaultBodyLimit::max(
                OTA_UPLOAD_MAX_BYTES + 64 * 1024,
            )),
        )
        .route("/api/v0/devices/{id}/ota/apply", post(device_ota_apply))
        .route("/api/v0/devices/{id}/ota/status", get(device_ota_status))
        .route("/ota/file/{token}", get(ota_file_download))
}

// --- helpers -------------------------------------------------------------------

type ApiError = (StatusCode, Json<Value>);

fn error_resp(status: StatusCode, detail: String) -> ApiError {
    (status, Json(json!({ "error": detail })))
}

fn apply_error_resp(e: OtaApplyError) -> ApiError {
    match e {
        OtaApplyError::Conflict(detail) => error_resp(StatusCode::CONFLICT, detail),
        OtaApplyError::BadRequest(detail) => error_resp(StatusCode::BAD_REQUEST, detail),
    }
}

fn channel_payload(state: &AppState) -> Value {
    json!({
        "channel_url": state.ota.channel_url(),
        "artifacts": state.ota.artifacts(),
    })
}

// --- channel -------------------------------------------------------------------

pub(super) async fn ota_channel_get(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(channel_payload(&state))
}

#[derive(serde::Deserialize)]
pub(super) struct OtaChannelPut {
    /// Empty string / null clears the channel.
    #[serde(default)]
    channel_url: Option<String>,
}

pub(super) async fn ota_channel_put(
    State(state): State<Arc<AppState>>,
    Json(body): Json<OtaChannelPut>,
) -> Result<Json<Value>, ApiError> {
    let url = body.channel_url.as_deref().map(str::trim);
    state
        .ota
        .set_channel_url(url.filter(|s| !s.is_empty()))
        .map_err(|e| error_resp(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(channel_payload(&state)))
}

#[derive(serde::Deserialize, Default)]
pub(super) struct OtaChannelQuery {
    /// Absent/empty = the configured channel.
    #[serde(default)]
    channel_url: Option<String>,
}

pub(super) async fn ota_channel_check(
    State(state): State<Arc<AppState>>,
    body: Option<Json<OtaChannelQuery>>,
) -> Result<Json<Value>, ApiError> {
    let manifest = state
        .ota
        .check_channel(body.and_then(|b| b.0.channel_url).as_deref())
        .await
        .map_err(|e| error_resp(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({
        "version": manifest.version,
        "version_code": manifest.version_code,
        "url": manifest.url,
        "sha256": manifest.sha256,
        "size": manifest.size,
    })))
}

pub(super) async fn ota_channel_fetch(
    State(state): State<Arc<AppState>>,
    body: Option<Json<OtaChannelQuery>>,
) -> Result<Json<Value>, ApiError> {
    let artifact = state
        .ota
        .fetch_channel(body.and_then(|b| b.0.channel_url).as_deref())
        .await
        .map_err(|e| error_resp(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({
        "artifact_id": artifact.artifact_id,
        "sha256": artifact.sha256,
        "size": artifact.size,
        "version_code": artifact.version_code,
        "version": artifact.version,
    })))
}

// --- artifacts -----------------------------------------------------------------

/// Console upload ("soft-router mode"): stream the multipart `file` field to
/// a staging file in the cache dir (no full-payload RAM buffering), hash it
/// streamingly, validate the APK structure, register content-addressed.
pub(super) async fn ota_artifacts_upload(
    State(state): State<Arc<AppState>>,
    mp: axum::extract::Multipart,
) -> Result<Json<Value>, ApiError> {
    use tokio::io::AsyncWriteExt;
    let mut staged_path = state.data_dir.join(crate::ota::OTA_CACHE_DIR);
    staged_path.push(format!(".staging-{}", crate::id::next("up")));
    let mut file = tokio::fs::File::create(&staged_path).await.map_err(|e| {
        error_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("stage create: {e}"),
        )
    })?;
    let result = stream_multipart_to(mp, &mut file, OTA_MAX_ARTIFACT_BYTES).await;
    let (size, _named) = match result {
        Ok(v) => v,
        Err(resp) => {
            drop(file);
            let _ = tokio::fs::remove_file(&staged_path).await;
            return Err(resp);
        }
    };
    if let Err(e) = file.flush().await {
        drop(file);
        let _ = tokio::fs::remove_file(&staged_path).await;
        return Err(error_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("stage flush: {e}"),
        ));
    }
    drop(file);
    let staged_for_ingest = staged_path.clone();
    let ota_service = state.ota.clone();
    let ingest_res =
        tokio::task::spawn_blocking(move || -> Result<crate::ota::OtaArtifact, String> {
            let (sha, _) =
                crate::ota::hash_file_streaming(&staged_for_ingest, OTA_MAX_ARTIFACT_BYTES)?;
            ota_service.ingest_upload(&staged_for_ingest, size, sha, None)
        })
        .await
        .map_err(|e| {
            let _ = std::fs::remove_file(&staged_path);
            error_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("ingest join: {e}"),
            )
        })?;
    let artifact = match ingest_res {
        Ok(a) => a,
        Err(e) => {
            let _ = tokio::fs::remove_file(&staged_path).await;
            return Err(error_resp(StatusCode::BAD_REQUEST, e));
        }
    };
    tracing::info!(sha = %artifact.sha256, size, "ota artifact uploaded");
    Ok(Json(json!({
        "artifact_id": artifact.artifact_id,
        "sha256": artifact.sha256,
        "size": artifact.size,
        "version_code": artifact.version_code,
    })))
}

/// Stream the single `file` multipart field into `out`; returns
/// (bytes written, client-declared filename).
async fn stream_multipart_to(
    mut mp: axum::extract::Multipart,
    out: &mut tokio::fs::File,
    max_bytes: u64,
) -> Result<(u64, Option<String>), ApiError> {
    use tokio::io::AsyncWriteExt;
    let mut written: u64 = 0;
    let mut filename: Option<String> = None;
    let mut found = false;
    while let Some(mut field) = mp
        .next_field()
        .await
        .map_err(|e| error_resp(StatusCode::BAD_REQUEST, format!("multipart: {e}")))?
    {
        if field.name() != Some("file") {
            continue;
        }
        found = true;
        filename = field.file_name().map(str::to_string);
        while let Some(chunk) = field
            .chunk()
            .await
            .map_err(|e| error_resp(StatusCode::BAD_REQUEST, format!("read file: {e}")))?
        {
            written = written.saturating_add(chunk.len() as u64);
            if written > max_bytes {
                return Err(error_resp(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!("payload exceeds {max_bytes} byte limit"),
                ));
            }
            out.write_all(&chunk).await.map_err(|e| {
                error_resp(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("stage write: {e}"),
                )
            })?;
        }
    }
    if !found {
        return Err(error_resp(
            StatusCode::BAD_REQUEST,
            "missing multipart field 'file'".into(),
        ));
    }
    Ok((written, filename))
}

// --- per-device apply / status ---------------------------------------------------

#[derive(serde::Deserialize)]
pub(super) struct OtaApplyBody {
    artifact_id: String,
    /// Required only for raw uploads whose artifact carries no version_code.
    #[serde(default)]
    version_code: Option<u32>,
}

pub(super) async fn device_ota_apply(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<OtaApplyBody>,
) -> Result<Json<Value>, ApiError> {
    let receipt = state
        .ota
        .apply(&id, &body.artifact_id, body.version_code)
        .map_err(apply_error_resp)?;
    Ok(Json(json!({
        "device": id,
        "state": "pushing",
        "token": receipt.token,
        "url": receipt.url,
        "expires_ms": receipt.expires_ms,
    })))
}

pub(super) async fn device_ota_status(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Json<Value> {
    // Contract v0.36 / R1 field blocker #2: this route MUST NOT touch
    // `hub.state` — a 50 ms console poll that takes hub.state can close a
    // lock cycle with the hub reader mid-progress-frame (serial-136 wedge).
    // `capable`/`connected` come from the OtaService's event-maintained cache
    // (DeviceJoined/DeviceLeft), so status polls are ota.inner-only.
    let (capable, connected) = state.ota.device_known(&id);
    let status = state.ota.status(&id);
    Json(json!({
        "state": status.state,
        "stage": status.stage,
        "percent": status.percent,
        "error": status.error,
        "version_code": status.version_code,
        "updated_at": status.updated_at,
        "target_sha256": status.target_sha256,
        "target_version_code": status.target_version_code,
        "capable": capable,
        "connected": connected,
    }))
}

// --- one-time download -----------------------------------------------------------

/// Parse a single RFC 9110 byte range header (`bytes=START-[END]`).
/// Returns `Ok(Some((start, end_inclusive)))` for a satisfiable range,
/// `Ok(None)` when no valid byte range is requested (fall back to 200 OK),
/// or `Err(())` for an unsatisfiable byte range (return 416).
fn parse_byte_range(header_val: &str, total_size: u64) -> Result<Option<(u64, u64)>, ()> {
    let trimmed = header_val.trim();
    let Some(spec) = trimmed.strip_prefix("bytes=") else {
        return Ok(None);
    };
    // Multi-range requests fall back to full 200 OK.
    if spec.contains(',') {
        return Ok(None);
    }
    let Some((start_str, end_str)) = spec.split_once('-') else {
        return Ok(None);
    };
    if start_str.is_empty() {
        return Ok(None);
    }
    let Ok(start) = start_str.trim().parse::<u64>() else {
        return Ok(None);
    };
    if total_size == 0 || start >= total_size {
        return Err(());
    }
    let end = if end_str.trim().is_empty() {
        total_size - 1
    } else {
        let Ok(parsed_end) = end_str.trim().parse::<u64>() else {
            return Ok(None);
        };
        if parsed_end < start {
            return Err(());
        }
        parsed_end.min(total_size - 1)
    };
    Ok(Some((start, end)))
}

/// The gateway fetches its APK here. The token IS the credential: single use,
/// 10-minute TTL, bound to the device it was issued for. Unknown/expired
/// tokens are a bare 404 (no capability disclosure).
///
/// Supports HTTP `Range: bytes=START-[END]` -> `206 Partial Content` so
/// Android `OtaDownloader`'s SHA-256-keyed `.part` resume contract works
/// natively against `hm-core` (v0.36 续传契约).
pub(super) async fn ota_file_download(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    request: axum::extract::Request,
) -> Result<Response, ApiError> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    // Enforce the token's device/peer binding when the server provides peer
    // info (production serves with ConnectInfo; in-process tests may not).
    let requester_ip = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0.ip());
    let range_header = request
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let path = state
        .ota
        .validate_token(&token, requester_ip)
        .map_err(|_| error_resp(StatusCode::NOT_FOUND, "unknown or expired token".into()))?;
    let mut file = tokio::fs::File::open(&path)
        .await
        .map_err(|e| error_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("open: {e}")))?;
    let size = file.metadata().await.map(|m| m.len()).unwrap_or(0);

    let parsed_range = match range_header.as_deref() {
        Some(h) => match parse_byte_range(h, size) {
            Ok(r) => r,
            Err(()) => {
                let mut resp = Response::new(axum::body::Body::empty());
                *resp.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
                if let Ok(v) = header::HeaderValue::from_str(&format!("bytes */{size}")) {
                    resp.headers_mut().insert(header::CONTENT_RANGE, v);
                }
                return Ok(resp);
            }
        },
        None => None,
    };

    state
        .ota
        .consume_token(&token, requester_ip)
        .map_err(|_| error_resp(StatusCode::NOT_FOUND, "unknown or expired token".into()))?;

    let (status, content_len, content_range, reader): (
        StatusCode,
        u64,
        Option<String>,
        tokio::io::Take<tokio::fs::File>,
    ) = if let Some((start, end)) = parsed_range {
        file.seek(std::io::SeekFrom::Start(start))
            .await
            .map_err(|e| error_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("seek: {e}")))?;
        let len = end - start + 1;
        (
            StatusCode::PARTIAL_CONTENT,
            len,
            Some(format!("bytes {start}-{end}/{size}")),
            file.take(len),
        )
    } else {
        (StatusCode::OK, size, None, file.take(size))
    };

    // Stream in bounded chunks (no full-payload RAM buffering) with the
    // crates already in the tree: futures::stream::unfold over tokio reads.
    let stream = futures::stream::unfold(reader, |mut reader| async move {
        let mut buf = bytes::BytesMut::zeroed(64 * 1024);
        match reader.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => Some((Ok::<_, std::io::Error>(buf.split_to(n).freeze()), reader)),
            Err(e) => Some((Err(e), reader)),
        }
    });
    let mut resp = Response::new(axum::body::Body::from_stream(stream));
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/vnd.android.package-archive"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        header::HeaderValue::from_static("attachment; filename=\"home-mate-gateway.apk\""),
    );
    resp.headers_mut().insert(
        header::ACCEPT_RANGES,
        header::HeaderValue::from_static("bytes"),
    );
    if let Some(cr) = content_range {
        if let Ok(v) = header::HeaderValue::from_str(&cr) {
            resp.headers_mut().insert(header::CONTENT_RANGE, v);
        }
    }
    if let Ok(v) = header::HeaderValue::from_str(&content_len.to_string()) {
        resp.headers_mut().insert(header::CONTENT_LENGTH, v);
    }
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::ota::test_support::attach_single_device_gateway;
    use crate::store::Store;
    use axum::http::StatusCode;

    /// The BARE OTA route table (no bearer middleware) over the full AppState
    /// stack, served on a real loopback listener. Middleware-level auth is
    /// covered separately by `paired_bearer_gate_blocks_and_unlocks_ota_routes`
    /// through the real `api::router`, and by `tests/auth.rs`.
    async fn spawn_app() -> (String, Arc<AppState>) {
        let data_dir = std::env::temp_dir().join(format!("hm-ota-api-{}", crate::id::next("d")));
        std::fs::create_dir_all(&data_dir).unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let state = AppState::new(store, data_dir, Default::default(), None);
        let app = super::routes().with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}"), state)
    }

    #[tokio::test]
    async fn channel_put_then_get_roundtrips_and_validates_scheme() {
        let (base, state) = spawn_app().await;
        let client = reqwest::Client::new();
        let res = client
            .put(format!("{base}/api/v0/ota/channel"))
            .json(&json!({ "channel_url": "https://example.test/ota/version.json" }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body: Value = res.json().await.unwrap();
        assert_eq!(body["channel_url"], "https://example.test/ota/version.json");
        let res = client
            .put(format!("{base}/api/v0/ota/channel"))
            .json(&json!({ "channel_url": "ftp://nope" }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        let res = client
            .get(format!("{base}/api/v0/ota/channel"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body: Value = res.json().await.unwrap();
        assert!(body["artifacts"].is_array());
        let _ = std::fs::remove_dir_all(&state.data_dir);
    }

    #[tokio::test]
    async fn download_token_serves_bounded_retries_then_404() {
        let (base, state) = spawn_app().await;
        attach_single_device_gateway(
            &state.hub,
            1,
            "r1-a",
            &[crate::gateway::OTA_SELF_INSTALL_CAPABILITY],
            true,
        );
        // Stage a valid fixture artifact (must pass APK validation) and
        // dispatch it.
        let mut content = b"PK\x03\x04".to_vec();
        content.extend_from_slice(&[0u8; 22]);
        content.extend_from_slice(b"AndroidManifest.xml");
        content.extend_from_slice(
            "homes.mymate.gateway"
                .encode_utf16()
                .flat_map(|u| u.to_le_bytes())
                .collect::<Vec<u8>>()
                .as_slice(),
        );
        let staged = state.data_dir.join("fixture.bin");
        std::fs::write(&staged, &content).unwrap();
        let (sha, size) =
            crate::ota::hash_file_streaming(&staged, crate::ota::OTA_MAX_ARTIFACT_BYTES).unwrap();
        let artifact = state.ota.ingest_upload(&staged, size, sha, None).unwrap();
        let receipt = state
            .ota
            .apply("r1-a", &artifact.artifact_id, Some(3))
            .unwrap();
        // The receipt URL targets the production bind (HM_BIND / 8930); this
        // test server lives on an ephemeral port, so fetch by token here and
        // assert only the URL SHAPE against the fixed contract.
        assert!(receipt.url.contains("/ota/file/otadl"));
        assert!(receipt.url.starts_with("http://127.0.0.1:"));
        let client = reqwest::Client::new();
        let token_url = format!("{base}/ota/file/{}", receipt.token);
        for attempt in 0..crate::ota::DOWNLOAD_TOKEN_MAX_USES {
            let res = client.get(&token_url).send().await.unwrap();
            assert_eq!(
                res.status(),
                StatusCode::OK,
                "attempt {} should succeed within bounded retries",
                attempt + 1
            );
            assert_eq!(
                res.headers().get("content-type").unwrap(),
                "application/vnd.android.package-archive"
            );
            let bytes = res.bytes().await.unwrap();
            assert_eq!(bytes, content.as_slice());
        }
        // Bounded uses exhausted: 5th fetch is a bare 404.
        let res = client.get(&token_url).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);

        // Unknown tokens never disclose more than "unknown or expired".
        let res = client
            .get(format!("{base}/ota/file/otadl-forged"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        let _ = std::fs::remove_dir_all(&state.data_dir);
    }

    #[tokio::test]
    async fn status_reports_idle_and_apply_conflicts_for_an_unknown_device() {
        let (base, state) = spawn_app().await;
        let client = reqwest::Client::new();
        let res = client
            .get(format!("{base}/api/v0/devices/ghost/ota/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body: Value = res.json().await.unwrap();
        assert_eq!(body["state"], "idle");
        // Apply for a device that never announced the capability: 409.
        let res = client
            .post(format!("{base}/api/v0/devices/ghost/ota/apply"))
            .json(&json!({ "artifact_id": "deadbeef", "version_code": 1 }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CONFLICT);
        let _ = std::fs::remove_dir_all(&state.data_dir);
    }

    /// Behavioral 401/200 through the REAL management middleware
    /// (`api::router` with `require_bearer` + ConnectInfo): a paired core
    /// refuses every OTA route without a Bearer and unlocks them with the
    /// provisioned household token. Loopback + unpaired can still pair.
    #[tokio::test]
    async fn paired_bearer_gate_blocks_and_unlocks_ota_routes() {
        let data_dir = std::env::temp_dir().join(format!("hm-ota-auth-{}", crate::id::next("d")));
        std::fs::create_dir_all(&data_dir).unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let state = AppState::new(store, data_dir, Default::default(), None);
        let app = crate::api::router(state.clone())
            .into_make_service_with_connect_info::<std::net::SocketAddr>();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let base = format!("http://{addr}");
        let client = reqwest::Client::new();

        // Unpaired + loopback: pair first (one-shot provision).
        let prov = client
            .post(format!("{base}/api/v0/auth/provision"))
            .send()
            .await
            .unwrap();
        assert_eq!(prov.status(), StatusCode::OK);
        let token = prov.json::<Value>().await.unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string();

        // Paired: no bearer => 401 on read AND mutating OTA routes.
        for (method, path) in [
            ("GET", "/api/v0/ota/channel"),
            ("PUT", "/api/v0/ota/channel"),
            ("POST", "/api/v0/ota/channel/check"),
            ("POST", "/api/v0/ota/channel/fetch"),
            ("POST", "/api/v0/ota/artifacts"),
            ("POST", "/api/v0/devices/r1-a/ota/apply"),
            ("GET", "/api/v0/devices/r1-a/ota/status"),
        ] {
            let req = match method {
                "GET" => client.get(format!("{base}{path}")),
                "PUT" => client.put(format!("{base}{path}")).json(&json!({})),
                _ => client.post(format!("{base}{path}")).json(&json!({})),
            };
            let resp = req.send().await.unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::UNAUTHORIZED,
                "paired core must refuse {method} {path} without a bearer"
            );
        }

        // With the household bearer: the read routes unlock.
        for path in ["/api/v0/ota/channel", "/api/v0/devices/r1-a/ota/status"] {
            let resp = client
                .get(format!("{base}{path}"))
                .header("Authorization", format!("Bearer {token}"))
                .send()
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::OK,
                "paired bearer must unlock GET {path}"
            );
        }
        let _ = std::fs::remove_dir_all(&state.data_dir);
    }

    #[tokio::test]
    async fn ota_file_download_supports_http_range_206_resume_and_416() {
        let (base, state) = spawn_app().await;
        attach_single_device_gateway(
            &state.hub,
            1,
            "r1-range",
            &[crate::gateway::OTA_SELF_INSTALL_CAPABILITY],
            true,
        );
        // Build a synthetic valid APK payload (> 4 KiB) and register it.
        let mut apk = Vec::new();
        apk.extend_from_slice(b"PK\x03\x04");
        apk.extend_from_slice(b"AndroidManifest.xml");
        apk.extend_from_slice(b"homes.mymate.gateway");
        for i in 0u32..4096 {
            apk.push((i % 251) as u8);
        }
        let staged = state
            .data_dir
            .join(crate::ota::OTA_CACHE_DIR)
            .join(".range-fixture.apk");
        std::fs::write(&staged, &apk).unwrap();
        let (sha, size) = crate::ota::hash_file_streaming(&staged, OTA_MAX_ARTIFACT_BYTES).unwrap();
        let art = state.ota.ingest_upload(&staged, size, sha, None).unwrap();

        let client = reqwest::Client::new();

        // 1. Range: bytes=1024- -> 206 Partial Content with exact remaining slice
        let r1 = state
            .ota
            .apply("r1-range", &art.artifact_id, Some(461))
            .unwrap();
        let resp206 = client
            .get(format!("{base}/ota/file/{}", r1.token))
            .header("Range", "bytes=1024-")
            .send()
            .await
            .unwrap();
        assert_eq!(resp206.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp206
                .headers()
                .get("accept-ranges")
                .and_then(|v| v.to_str().ok()),
            Some("bytes")
        );
        assert_eq!(
            resp206
                .headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok()),
            Some(format!("bytes 1024-{}/{size}", size - 1).as_str())
        );
        let slice = resp206.bytes().await.unwrap();
        assert_eq!(slice.as_ref(), &apk[1024..]);

        // Fail then re-apply to test unsatisfiable Range -> 416
        state
            .ota
            .on_progress("r1-range", "failed", None, Some("reset".into()), Some(461));
        let r2 = state
            .ota
            .apply("r1-range", &art.artifact_id, Some(461))
            .unwrap();
        let resp416 = client
            .get(format!("{base}/ota/file/{}", r2.token))
            .header("Range", format!("bytes={}-", size + 100))
            .send()
            .await
            .unwrap();
        assert_eq!(resp416.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            resp416
                .headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok()),
            Some(format!("bytes */{size}").as_str())
        );

        // 416 must NOT consume any of the 4 bounded download retries.
        for attempt in 0..crate::ota::DOWNLOAD_TOKEN_MAX_USES {
            let ok_after_416 = client
                .get(format!("{base}/ota/file/{}", r2.token))
                .header("Range", "bytes=0-15")
                .send()
                .await
                .unwrap();
            assert_eq!(
                ok_after_416.status(),
                StatusCode::PARTIAL_CONTENT,
                "416 must not burn retry #{}",
                attempt + 1
            );
        }
        let exhausted = client
            .get(format!("{base}/ota/file/{}", r2.token))
            .send()
            .await
            .unwrap();
        assert_eq!(exhausted.status(), StatusCode::NOT_FOUND);
        let _ = std::fs::remove_dir_all(&state.data_dir);
    }
}
