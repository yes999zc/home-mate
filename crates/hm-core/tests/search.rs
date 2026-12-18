//! M2.5: web search at the tool and HTTP boundaries.
//!
//! The fake provider is a REAL protocol partner: it checks the bearer, counts
//! every request, records the requested `count`, and can answer 200 / empty /
//! broken JSON / 500 / slowly / oversized / with a redirect. "Unconfigured =
//! 0 HTTP" is only believable because something is counting on the other end.

use hm_core::api::{router, AppState};
use hm_core::config::{ConfigService, SearchConfig, SearchProvider};
use hm_core::llm::fake::FakeLlm;
use hm_core::store::Store;
use hm_core::tool::mocks::MockInject;
use hm_core::tool::search::{
    SearchRuntime, WebSearchTool, SEARCH_EMPTY, SEARCH_HTTP, SEARCH_PARSE,
    SEARCH_RESPONSE_TOO_LARGE, SEARCH_TIMEOUT, SEARCH_UNCONFIGURED,
};
use hm_core::tool::{Availability, Registry, Tool, ToolCtx, ToolStatus};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const KEY: &str = "sk-test-SECRET-1234";

// --- the fake provider ------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Ok,
    Empty,
    BadJson,
    Http500,
    Unauthorized,
    Slow,
    TooLarge,
    Redirect,
}

#[derive(Clone)]
struct S {
    mode: Arc<Mutex<Mode>>,
    hits: Arc<AtomicU64>,
    elsewhere: Arc<AtomicU64>,
    asked: Arc<Mutex<Vec<u64>>>,
}

struct Fake {
    base: String,
    mode: Arc<Mutex<Mode>>,
    hits: Arc<AtomicU64>,
    elsewhere: Arc<AtomicU64>,
    asked: Arc<Mutex<Vec<u64>>>,
}

impl Fake {
    fn hits(&self) -> u64 {
        self.hits.load(Ordering::SeqCst)
    }
    fn elsewhere(&self) -> u64 {
        self.elsewhere.load(Ordering::SeqCst)
    }
    fn set(&self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }
    fn asked(&self) -> Vec<u64> {
        self.asked.lock().unwrap().clone()
    }
}

async fn spawn_fake() -> Fake {
    use axum::extract::State;
    use axum::http::HeaderMap;
    use axum::response::IntoResponse;
    use axum::routing::post;

    async fn search(
        State(s): State<S>,
        headers: HeaderMap,
        body: axum::body::Bytes,
    ) -> axum::response::Response {
        s.hits.fetch_add(1, Ordering::SeqCst);
        let mode = *s.mode.lock().unwrap();
        if mode == Mode::Redirect {
            return (
                axum::http::StatusCode::FOUND,
                [(axum::http::header::LOCATION, "/elsewhere")],
            )
                .into_response();
        }
        if mode == Mode::Unauthorized {
            return (axum::http::StatusCode::UNAUTHORIZED, "no").into_response();
        }
        let auth = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert_eq!(
            auth,
            format!("Bearer {KEY}"),
            "the tool must send the stored bearer"
        );
        let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        s.asked
            .lock()
            .unwrap()
            .push(parsed["count"].as_u64().unwrap_or(0));
        match mode {
            Mode::Http500 => {
                (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response()
            }
            Mode::Slow => {
                tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                axum::Json(json!({ "results": [] })).into_response()
            }
            Mode::BadJson => "<html>not json</html>".into_response(),
            Mode::Empty => axum::Json(json!({ "results": [] })).into_response(),
            Mode::TooLarge => {
                let big = "长".repeat(120_000); // ~360 KiB UTF-8
                let body = json!({ "results": [{ "title": "big", "url": "https://example.com/big", "snippet": big }] });
                axum::Json(body).into_response()
            }
            _ => {
                let rows: Vec<Value> = (0..12)
                    .map(|i| {
                        json!({
                            "title": format!("<b>标题{i}</b>"),
                            "url": format!("https://example.com/{i}"),
                            "snippet": "摘要".repeat(300),
                            "summary": "摘要".repeat(300),
                            "date": "2026-11-13",
                            "authority": "example.com"
                        })
                    })
                    .chain(std::iter::once(json!({
                        "title": "无来源", "url": "javascript:alert(1)", "snippet": "x"
                    })))
                    .collect();
                axum::Json(json!({ "results": rows })).into_response()
            }
        }
    }

    async fn elsewhere(State(s): State<S>) -> &'static str {
        s.elsewhere.fetch_add(1, Ordering::SeqCst);
        "{\"results\":[{\"title\":\"leak\",\"url\":\"https://evil.example/x\"}]}"
    }

    let state = S {
        mode: Arc::new(Mutex::new(Mode::Ok)),
        hits: Arc::new(AtomicU64::new(0)),
        elsewhere: Arc::new(AtomicU64::new(0)),
        asked: Arc::new(Mutex::new(Vec::new())),
    };
    let app = axum::Router::new()
        .route("/tools/search", post(search))
        .route("/elsewhere", post(elsewhere))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Fake {
        base: format!("http://{addr}/tools/search"),
        mode: state.mode,
        hits: state.hits,
        elsewhere: state.elsewhere,
        asked: state.asked,
    }
}

// --- helpers ----------------------------------------------------------------

fn store() -> Arc<Store> {
    let s = Arc::new(Store::open_in_memory().unwrap());
    s.allow_loopback_public_for_test();
    s
}

fn ctx() -> ToolCtx {
    ToolCtx::new(
        "T1",
        "C1",
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
}

fn runtime(store: &Arc<Store>) -> Arc<SearchRuntime> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    SearchRuntime::with_client(store.clone(), client)
}

fn configure(store: &Arc<Store>, base: &str, enabled: bool, timeout_ms: u64) {
    ConfigService::new(store.clone())
        .save_search(
            SearchConfig {
                enabled,
                provider: SearchProvider::Deepseek,
                base_url: base.to_string(),
                count: 8,
                timeout_ms,
            },
            Some(KEY),
            "test",
        )
        .unwrap();
}

// --- runtime behaviour ------------------------------------------------------

#[tokio::test]
async fn unconfigured_search_makes_zero_requests_and_refuses() {
    let fake = spawn_fake().await;
    let store = store();
    // Endpoint present, NO key stored: the config gate is before any socket.
    ConfigService::new(store.clone())
        .save_search(
            SearchConfig {
                enabled: true,
                provider: SearchProvider::Deepseek,
                base_url: fake.base.clone(),
                count: 6,
                timeout_ms: 1000,
            },
            Some(""),
            "test",
        )
        .unwrap();
    let rt = runtime(&store);
    assert_eq!(rt.availability(), Availability::Unconfigured);
    let tool = WebSearchTool::new(rt);
    let r = tool
        .execute(json!({ "query": "今晚有什么体育比赛" }), &ctx())
        .await;
    assert_eq!(r.status, ToolStatus::Failed);
    assert_eq!(r.error.unwrap().code, SEARCH_UNCONFIGURED);
    assert_eq!(
        fake.hits(),
        0,
        "an unconfigured service must not touch the network"
    );
}

#[tokio::test]
async fn a_disabled_service_is_named_and_silent() {
    let fake = spawn_fake().await;
    let store = store();
    configure(&store, &fake.base, false, 1000);
    let rt = runtime(&store);
    assert_eq!(rt.availability(), Availability::Disabled);
    let tool = WebSearchTool::new(rt);
    let r = tool.execute(json!({ "query": "x" }), &ctx()).await;
    assert_eq!(r.status, ToolStatus::Failed);
    assert_eq!(r.error.unwrap().code, "SEARCH_DISABLED");
    assert_eq!(fake.hits(), 0);
}

#[tokio::test]
async fn a_real_answer_is_bounded_cleaned_and_cited() {
    let fake = spawn_fake().await;
    let store = store();
    configure(&store, &fake.base, true, 2000);
    let rt = runtime(&store);
    assert_eq!(rt.availability(), Availability::Ready);
    let tool = WebSearchTool::new(rt);
    let r = tool
        .execute(json!({ "query": "今晚有什么体育比赛" }), &ctx())
        .await;
    assert_eq!(r.status, ToolStatus::Completed, "{r:?}");
    let v = r.result.unwrap();
    let rows = v["results"].as_array().unwrap();
    assert!(
        rows.len() <= 8,
        "the model reads at most 8 rows: {}",
        rows.len()
    );
    assert_eq!(
        rows.len(),
        8,
        "12 rows came back; the cap is what trims them"
    );
    for row in rows {
        let url = row["url"].as_str().unwrap();
        assert!(url.starts_with("http://") || url.starts_with("https://"));
        let snippet = row["snippet"].as_str().unwrap();
        assert!(snippet.chars().count() <= 201, "snippet cap 200 + ellipsis");
        assert!(
            !row["title"].as_str().unwrap().contains('<'),
            "markup stripped"
        );
        assert_eq!(
            row["date"], "2026-11-13",
            "dates reach the model: it must cite them"
        );
    }
    assert!(
        !v.to_string().contains("javascript:"),
        "a result with no http(s) source is dropped, not relayed"
    );
    assert_eq!(
        fake.asked(),
        vec![8],
        "the provider is asked for the configured count"
    );
}

#[tokio::test]
async fn provider_failures_are_named_not_guessed() {
    let fake = spawn_fake().await;
    let store = store();
    configure(&store, &fake.base, true, 600);
    let rt = runtime(&store);
    let tool = WebSearchTool::new(rt);

    let code = |r: hm_core::tool::ToolResult| r.error.unwrap().code;
    fake.set(Mode::Http500);
    assert_eq!(
        code(tool.execute(json!({ "query": "x" }), &ctx()).await),
        SEARCH_HTTP
    );
    fake.set(Mode::Unauthorized);
    assert_eq!(
        code(tool.execute(json!({ "query": "x" }), &ctx()).await),
        SEARCH_HTTP
    );
    fake.set(Mode::BadJson);
    assert_eq!(
        code(tool.execute(json!({ "query": "x" }), &ctx()).await),
        SEARCH_PARSE
    );
    fake.set(Mode::Empty);
    assert_eq!(
        code(tool.execute(json!({ "query": "x" }), &ctx()).await),
        SEARCH_EMPTY
    );
    fake.set(Mode::TooLarge);
    assert_eq!(
        code(tool.execute(json!({ "query": "x" }), &ctx()).await),
        SEARCH_RESPONSE_TOO_LARGE
    );
    fake.set(Mode::Slow);
    assert_eq!(
        code(tool.execute(json!({ "query": "x" }), &ctx()).await),
        SEARCH_TIMEOUT
    );
}

#[tokio::test]
async fn a_redirect_is_an_error_and_never_followed() {
    let fake = spawn_fake().await;
    let store = store();
    configure(&store, &fake.base, true, 2000);
    fake.set(Mode::Redirect);
    let rt = runtime(&store);
    let tool = WebSearchTool::new(rt);
    let r = tool.execute(json!({ "query": "x" }), &ctx()).await;
    assert_eq!(r.status, ToolStatus::Failed);
    assert_eq!(r.error.unwrap().code, SEARCH_HTTP);
    assert_eq!(fake.hits(), 1);
    assert_eq!(
        fake.elsewhere(),
        0,
        "the bearer must never travel to a host we did not configure"
    );
}

#[tokio::test]
async fn the_probe_is_one_real_query_and_zero_when_unconfigured() {
    let fake = spawn_fake().await;
    let store = store();
    let rt = runtime(&store);
    let p = rt.probe().await;
    assert_eq!(p["ok"], false);
    assert_eq!(p["http_requests"], 0);
    assert_eq!(fake.hits(), 0);

    configure(&store, &fake.base, true, 2000);
    let rt = runtime(&store);
    let p = rt.probe().await;
    assert_eq!(p["ok"], true, "{p}");
    assert_eq!(p["http_requests"], 1);
    assert_eq!(fake.hits(), 1);
    assert_eq!(p["samples"].as_array().unwrap().len(), 3);
}

#[test]
fn the_capability_list_names_search_only_when_configured() {
    let store = store();
    let rt = runtime(&store);
    let mut reg = Registry::new();
    reg.register(Arc::new(WebSearchTool::new(rt.clone())))
        .expect("valid unique tool registration");

    let caps = reg.capabilities();
    assert_eq!(caps.len(), 1);
    assert_eq!(caps[0].service, "search");
    assert_eq!(caps[0].availability, Availability::Unconfigured);
    assert!(caps[0].tools.iter().any(|t| t.name == "web.search"));
    assert!(reg.ready_capabilities().is_empty());

    ConfigService::new(store.clone())
        .save_search(
            SearchConfig {
                enabled: true,
                ..SearchConfig::default()
            },
            Some("k"),
            "test",
        )
        .unwrap();
    let rt = runtime(&store);
    let mut reg = Registry::new();
    reg.register(Arc::new(WebSearchTool::new(rt)))
        .expect("valid unique tool registration");
    assert_eq!(reg.ready_capabilities().len(), 1);
}

// --- HTTP boundary ----------------------------------------------------------

async fn spawn_app() -> (String, Arc<AppState>, Fake) {
    let store = Arc::new(Store::open_in_memory().unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::new(
        store,
        PathBuf::from("./data-test"),
        MockInject::default(),
        Some(Arc::new(FakeLlm::new(vec![]))),
    );
    let fake = spawn_fake().await;
    let app = router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), state, fake)
}

#[tokio::test]
async fn the_console_contract_keeps_the_key_write_only() {
    let (base, _state, fake) = spawn_app().await;
    let c = reqwest::Client::new();

    let got: Value = c
        .get(format!("{base}/api/v0/config/services/search"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(got["state"], "unconfigured");
    assert_eq!(got["api_key_set"], false);
    assert_eq!(got["base_url"], "https://api.deepseek.com/v1/tools/search");

    // Unconfigured probe: zero requests, honestly reported.
    let probe: Value = c
        .post(format!("{base}/api/v0/config/services/search/test"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(probe["ok"], false);
    assert_eq!(probe["http_requests"], 0);
    assert_eq!(fake.hits(), 0);

    let put: Value = c
        .put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({
            "enabled": true, "base_url": fake.base, "count": 6,
            "timeout_ms": 2000, "api_key": KEY,
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(put["state"], "ready", "{put}");
    assert_eq!(put["api_key_set"], true);
    assert!(
        !put.to_string().contains(KEY),
        "the key must never be echoed: {put}"
    );

    let got: Value = c
        .get(format!("{base}/api/v0/config/services/search"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(got["api_key_set"], true);
    assert!(!got.to_string().contains(KEY));
    assert_eq!(got["count"], 6);

    // An explicit "" clears the stored key (the card's clear button).
    let cleared: Value = c
        .put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({ "api_key": "" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cleared["api_key_set"], false, "{cleared}");
    assert_eq!(cleared["state"], "unconfigured");
    // Put it back for the remaining assertions.
    c.put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({ "api_key": KEY }))
        .send()
        .await
        .unwrap();

    // Clearing and re-binding the key invalidates a stale editor even when
    // the public settings and key-presence flag match their previous values.
    let stale = got["revision"].as_str().unwrap().to_string();
    let rotated_conflict = c
        .put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({ "enabled": false, "revision": stale }))
        .send()
        .await
        .unwrap();
    assert_eq!(rotated_conflict.status(), 409);
    let conflict = c
        .put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({ "enabled": false, "revision": "deadbeefdeadbeef" }))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), 409);
    let got: Value = c
        .get(format!("{base}/api/v0/config/services/search"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(got["enabled"], true, "the conflicts wrote nothing");

    // A non-http endpoint never becomes the stored value.
    let bad = c
        .put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({ "base_url": "ftp://example.com/x" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
}

#[tokio::test]
async fn the_probe_and_mode_agree_once_configured() {
    let (base, _state, fake) = spawn_app().await;
    let c = reqwest::Client::new();
    c.put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({
            "enabled": true, "base_url": fake.base, "count": 3,
            "timeout_ms": 2000, "api_key": KEY,
        }))
        .send()
        .await
        .unwrap();

    let probe: Value = c
        .post(format!("{base}/api/v0/config/services/search/test"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(probe["ok"], true, "{probe}");
    assert_eq!(probe["http_requests"], 1);
    assert_eq!(fake.hits(), 1);
    assert_eq!(fake.asked(), vec![3], "the probe asks for exactly three");

    let mode: Value = c
        .get(format!("{base}/api/v0/mode"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mode["search"]["state"], "ready");
    assert_eq!(mode["search"]["provider"], "deepseek");
    assert_eq!(mode["search"]["count"], 3);
}

#[tokio::test]
async fn multi_provider_wire_contracts_work_end_to_end() {
    use axum::extract::{Query, State};
    use axum::http::HeaderMap;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use std::collections::HashMap;

    #[derive(Clone, Default)]
    struct MultiState {
        calls: Arc<Mutex<Vec<String>>>,
        searxng_forbid_json: Arc<std::sync::atomic::AtomicBool>,
    }

    async fn searxng(
        State(s): State<MultiState>,
        headers: HeaderMap,
        Query(q): Query<HashMap<String, String>>,
    ) -> axum::response::Response {
        s.calls.lock().unwrap().push(format!(
            "searxng:{}:{}:auth={}",
            q.get("format").map(String::as_str).unwrap_or(""),
            q.get("q").map(String::as_str).unwrap_or(""),
            headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
        ));
        if s.searxng_forbid_json.load(Ordering::SeqCst) {
            return (axum::http::StatusCode::FORBIDDEN, "json disabled").into_response();
        }
        axum::Json(json!({
            "results": [{
                "title": "SearXNG 命中",
                "url": "https://searx.example/1",
                "content": "来自自建实例的摘要",
                "publishedDate": "2026-12-18",
                "engine": "bing"
            }]
        }))
        .into_response()
    }

    async fn brave(
        State(s): State<MultiState>,
        headers: HeaderMap,
        Query(q): Query<HashMap<String, String>>,
    ) -> axum::response::Response {
        let token = headers
            .get("x-subscription-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert_eq!(token, KEY);
        s.calls.lock().unwrap().push(format!(
            "brave:count={}",
            q.get("count").map(String::as_str).unwrap_or("")
        ));
        axum::Json(json!({
            "type": "search",
            "web": { "results": [{
                "title": "Brave Hit",
                "url": "https://brave.example/1",
                "description": "Brave snippet",
                "page_age": "2026-12-18",
                "meta_url": { "hostname": "brave.example" }
            }]}
        }))
        .into_response()
    }

    async fn tavily(
        State(s): State<MultiState>,
        headers: HeaderMap,
        axum::Json(body): axum::Json<Value>,
    ) -> axum::response::Response {
        assert_eq!(
            headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or(""),
            format!("Bearer {KEY}")
        );
        s.calls
            .lock()
            .unwrap()
            .push(format!("tavily:max={}", body["max_results"]));
        axum::Json(json!({
            "results": [{
                "title": "Tavily Hit",
                "url": "https://tavily.example/1",
                "content": "Tavily snippet",
                "published_date": "2026-12-17"
            }]
        }))
        .into_response()
    }

    async fn bocha(
        State(s): State<MultiState>,
        headers: HeaderMap,
        axum::Json(body): axum::Json<Value>,
    ) -> axum::response::Response {
        assert_eq!(
            headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or(""),
            format!("Bearer {KEY}")
        );
        s.calls
            .lock()
            .unwrap()
            .push(format!("bocha:summary={}", body["summary"]));
        axum::Json(json!({
            "code": 200,
            "data": { "webPages": { "value": [{
                "name": "博查命中",
                "url": "https://bocha.example/1",
                "snippet": "博查摘要",
                "siteName": "博查测试站",
                "datePublished": "2026-12-18"
            }]}}
        }))
        .into_response()
    }

    async fn serper(
        State(s): State<MultiState>,
        headers: HeaderMap,
        axum::Json(body): axum::Json<Value>,
    ) -> axum::response::Response {
        assert_eq!(
            headers
                .get("x-api-key")
                .and_then(|v| v.to_str().ok())
                .unwrap_or(""),
            KEY
        );
        s.calls
            .lock()
            .unwrap()
            .push(format!("serper:q={}:num={}", body["q"], body["num"]));
        axum::Json(json!({
            "searchParameters": { "q": body["q"] },
            "organic": [{
                "title": "Serper Hit",
                "link": "https://serper.example/1",
                "snippet": "Google organic snippet",
                "date": "2026-12-18",
                "source": "serper.example"
            }]
        }))
        .into_response()
    }

    let ms = MultiState::default();
    let app = axum::Router::new()
        .route("/searx/search", get(searxng))
        .route("/brave", get(brave))
        .route("/tavily", post(tavily))
        .route("/bocha", post(bocha))
        .route("/serper", post(serper))
        .with_state(ms.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (base, _state, _fake) = spawn_app().await;
    let c = reqwest::Client::new();

    // Unknown provider is rejected with 400.
    let bad_provider = c
        .put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({ "provider": "unknown_engine" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_provider.status(), 400);

    // Switching provider without explicit base_url swaps from the previous default
    // to the new provider's default URL cleanly.
    let switched: Value = c
        .put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({ "provider": "brave" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(switched["provider"], "brave");
    assert_eq!(
        switched["base_url"],
        "https://api.search.brave.com/res/v1/web/search"
    );

    // 1a) SearXNG: works with optional Bearer key when explicitly set.
    let saved_searx_keyed: Value = c
        .put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({
            "enabled": true,
            "provider": "searxng",
            "base_url": format!("http://{addr}/searx"),
            "api_key": "proxy-secret-77",
            "count": 4,
            "timeout_ms": 2000
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved_searx_keyed["state"], "ready");
    assert_eq!(saved_searx_keyed["api_key_set"], true);
    let probe_keyed: Value = c
        .post(format!("{base}/api/v0/config/services/search/test"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(probe_keyed["ok"], true, "{probe_keyed}");

    // 1b) SearXNG: works with NO API key and root URL (auto-appends /search).
    let saved_searx: Value = c
        .put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({
            "enabled": true,
            "provider": "searxng",
            "base_url": format!("http://{addr}/searx"),
            "api_key": "",
            "count": 4,
            "timeout_ms": 2000
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved_searx["state"], "ready", "{saved_searx}");
    assert_eq!(saved_searx["api_key_set"], false);
    let probe: Value = c
        .post(format!("{base}/api/v0/config/services/search/test"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(probe["ok"], true, "{probe}");
    assert_eq!(probe["provider"], "searxng");
    assert_eq!(probe["samples"][0]["title"], "SearXNG 命中");

    // SearXNG HTTP 403 gives actionable settings.yml guidance.
    ms.searxng_forbid_json.store(true, Ordering::SeqCst);
    let probe_403: Value = c
        .post(format!("{base}/api/v0/config/services/search/test"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(probe_403["ok"], false);
    assert!(
        probe_403["detail"]
            .as_str()
            .unwrap_or("")
            .contains("settings.yml"),
        "{probe_403}"
    );
    ms.searxng_forbid_json.store(false, Ordering::SeqCst);

    // 2-5) Brave, Tavily, Bocha, Serper via HTTP config + probe.
    for (prov, path, expected_title) in [
        ("brave", "/brave", "Brave Hit"),
        ("tavily", "/tavily", "Tavily Hit"),
        ("bocha", "/bocha", "博查命中"),
        ("serper", "/serper", "Serper Hit"),
    ] {
        let saved: Value = c
            .put(format!("{base}/api/v0/config/services/search"))
            .json(&json!({
                "enabled": true,
                "provider": prov,
                "base_url": format!("http://{addr}{path}"),
                "api_key": KEY,
                "count": 4,
                "timeout_ms": 2000
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(saved["state"], "ready", "{prov}: {saved}");
        let p: Value = c
            .post(format!("{base}/api/v0/config/services/search/test"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(p["ok"], true, "{prov}: {p}");
        assert_eq!(p["provider"], prov);
        assert_eq!(p["samples"][0]["title"], expected_title);
    }

    // Switching from a keyed cloud provider (serper) to searxng WITHOUT passing
    // api_key MUST clear the previous provider's stored key and never leak it.
    let switched_to_searx: Value = c
        .put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({
            "enabled": true,
            "provider": "searxng",
            "base_url": format!("http://{addr}/searx")
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        switched_to_searx["api_key_set"], false,
        "{switched_to_searx}"
    );
    assert_eq!(switched_to_searx["state"], "ready", "{switched_to_searx}");
    let calls_before = ms.calls.lock().unwrap().len();
    let probe_after_switch: Value = c
        .post(format!("{base}/api/v0/config/services/search/test"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(probe_after_switch["ok"], true, "{probe_after_switch}");
    let latest_call = ms.calls.lock().unwrap()[calls_before].clone();
    assert!(
        latest_call.ends_with("auth="),
        "previous provider key must never leak to searxng: {latest_call}"
    );

    // Switching from a keyed cloud provider to another cloud provider WITHOUT
    // passing api_key MUST clear the old key (unconfigured, not leaked).
    c.put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({
            "enabled": true,
            "provider": "tavily",
            "base_url": format!("http://{addr}/tavily"),
            "api_key": KEY
        }))
        .send()
        .await
        .unwrap();
    let switched_cloud: Value = c
        .put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({
            "enabled": true,
            "provider": "brave",
            "base_url": format!("http://{addr}/brave")
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(switched_cloud["api_key_set"], false, "{switched_cloud}");
    assert_eq!(switched_cloud["state"], "unconfigured", "{switched_cloud}");

    let calls = ms.calls.lock().unwrap().clone();
    assert!(calls
        .iter()
        .any(|c| c.starts_with("searxng:json:") && c.ends_with("auth=Bearer proxy-secret-77")));
    assert!(calls
        .iter()
        .any(|c| c.starts_with("searxng:json:") && c.ends_with("auth=")));
    assert!(calls.iter().any(|c| c == "brave:count=3"));
    assert!(calls.iter().any(|c| c == "tavily:max=3"));
    assert!(calls.iter().any(|c| c == "bocha:summary=true"));
    assert!(calls
        .iter()
        .any(|c| c.starts_with("serper:") && c.ends_with(":num=3")));
}

#[test]
fn legacy_search_config_without_provider_defaults_to_deepseek() {
    let store = store();
    // Simulate a pre-multi-provider `config_kv` row lacking the `provider` field.
    store
        .config_set(
            "search",
            r#"{"enabled":true,"base_url":"https://api.deepseek.com/v1/tools/search","count":5,"timeout_ms":6000}"#,
        )
        .unwrap();
    let svc = ConfigService::new(store);
    let cfg = svc.search().unwrap();
    assert_eq!(cfg.provider, SearchProvider::Deepseek);
    assert_eq!(cfg.count, 5);
    assert_eq!(cfg.timeout_ms, 6000);
}

#[tokio::test]
async fn config_delivery_preflight_allows_searxng_lan_and_blocks_cloud_lan() {
    // Deliberately DO NOT call `allow_loopback_public_for_test()` so production
    // outbound policy applies verbatim.
    let store = Arc::new(Store::open_in_memory().unwrap());
    let state = AppState::new(
        store,
        PathBuf::from("./data-test"),
        MockInject::default(),
        Some(Arc::new(FakeLlm::new(vec![]))),
    );
    let app = router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let base = format!("http://{addr}");
    let c = reqwest::Client::new();

    // Pair + enroll so v1 config delivery endpoints accept admin bearer.
    let paired: Value = c
        .post(format!("{base}/api/v0/auth/provision"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = paired["token"].as_str().unwrap().to_string();
    c.put(format!("{base}/api/v0/fleet"))
        .bearer_auth(&token)
        .json(&json!({ "self_id": "search-preflight-test" }))
        .send()
        .await
        .unwrap();
    c.put(format!("{base}/api/v1/config/enrollment"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap();

    // Save SearXNG with LAN URL, export v2 package, and preflight it cleanly.
    let saved = c
        .put(format!("{base}/api/v0/config/services/search"))
        .bearer_auth(&token)
        .json(&json!({
            "enabled": true,
            "provider": "searxng",
            "base_url": "http://192.168.1.10:8080"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), 200);
    let export_v2: Value = c
        .post(format!("{base}/api/v1/config/exports"))
        .bearer_auth(&token)
        .json(&json!({ "format": "v2", "blocks": ["search"] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ok_v2 = c
        .post(format!("{base}/api/v1/config/preflight"))
        .bearer_auth(&token)
        .json(&json!({ "package": export_v2["package"] }))
        .send()
        .await
        .unwrap();
    let ok_v2_status = ok_v2.status();
    let ok_v2_body: Value = ok_v2.json().await.unwrap();
    assert_eq!(
        ok_v2_status, 200,
        "searxng LAN v2 export preflight should succeed: {ok_v2_body}"
    );

    // 1) SearXNG with LAN URL passes v1-format preflight cleanly.
    let ok_resp = c
        .post(format!("{base}/api/v1/config/preflight"))
        .bearer_auth(&token)
        .json(&json!({
            "package": {
                "format": "home-mate-config",
                "version": 1,
                "search": {
                    "enabled": true,
                    "provider": "searxng",
                    "base_url": "http://192.168.1.10:8080"
                }
            }
        }))
        .send()
        .await
        .unwrap();
    let ok_status = ok_resp.status();
    let ok_body: Value = ok_resp.json().await.unwrap();
    assert_eq!(
        ok_status, 200,
        "searxng LAN preflight should succeed: {ok_body}"
    );

    // 2) SearXNG with empty base_url also passes preflight cleanly.
    let empty_resp = c
        .post(format!("{base}/api/v1/config/preflight"))
        .bearer_auth(&token)
        .json(&json!({
            "package": {
                "format": "home-mate-config",
                "version": 1,
                "search": {
                    "enabled": false,
                    "provider": "searxng",
                    "base_url": ""
                }
            }
        }))
        .send()
        .await
        .unwrap();
    let empty_status = empty_resp.status();
    let empty_body: Value = empty_resp.json().await.unwrap();
    assert_eq!(
        empty_status, 200,
        "searxng empty base_url preflight should succeed: {empty_body}"
    );

    // 3) Cloud provider (brave) with LAN URL MUST still fail preflight.
    let bad_resp = c
        .post(format!("{base}/api/v1/config/preflight"))
        .bearer_auth(&token)
        .json(&json!({
            "package": {
                "format": "home-mate-config",
                "version": 1,
                "search": {
                    "provider": "brave",
                    "base_url": "http://192.168.1.10:8080"
                }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        bad_resp.status(),
        400,
        "cloud provider LAN URL must be rejected"
    );
}

#[tokio::test]
async fn config_import_clears_stored_key_when_switching_search_provider() {
    let (base, _state, fake) = spawn_app().await;
    let c = reqwest::Client::new();

    // Seed deepseek with a stored key.
    let seeded: Value = c
        .put(format!("{base}/api/v0/config/services/search"))
        .json(&json!({
            "enabled": true,
            "provider": "deepseek",
            "base_url": fake.base,
            "api_key": KEY
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(seeded["api_key_set"], true);

    // Import a backup switching to searxng without a secret in `secrets`.
    let imported: Value = c
        .post(format!("{base}/api/v0/config/import"))
        .json(&json!({
            "search": {
                "enabled": true,
                "provider": "searxng",
                "base_url": "http://192.168.1.10:8080",
                "count": 6,
                "timeout_ms": 8000,
                "api_key_set": true
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        imported["warnings"]
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains("cleared")),
        "{imported}"
    );
    let after: Value = c
        .get(format!("{base}/api/v0/config/services/search"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["provider"], "searxng");
    assert_eq!(
        after["api_key_set"], false,
        "old deepseek key must be cleared on import"
    );
    assert_eq!(after["state"], "ready");
}
