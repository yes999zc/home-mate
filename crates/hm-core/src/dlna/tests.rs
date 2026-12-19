use super::*;
use crate::api::{router, AppState};
use crate::tool::mocks::MockInject;
use axum::http::StatusCode;
use axum::routing::any;
use axum::Router;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

#[test]
fn xml_escape_unescape_and_didl_parse() {
    let raw = r#"Song <1> & "2" '3'"#;
    let esc = xml::xml_escape(raw);
    assert_eq!(esc, "Song &lt;1&gt; &amp; &quot;2&quot; &apos;3&apos;");
    assert_eq!(xml::xml_unescape(&esc), raw);

    let didl = r#"<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/"><item id="1" parentID="0" restricted="1"><dc:title>Jay &amp; Silence</dc:title><upnp:artist>Test Artist</upnp:artist><res protocolInfo="http-get:*:audio/flac:*" duration="0:03:45.500">http://192.168.1.5:8097/stream.flac</res></item></DIDL-Lite>"#;
    let meta = xml::parse_didl_metadata(didl);
    assert_eq!(meta.title, "Jay & Silence");
    assert_eq!(meta.artist, "Test Artist");
    assert_eq!(meta.duration, "0:03:45.500");

    assert_eq!(xml::format_upnp_time(0), "00:00:00");
    assert_eq!(xml::format_upnp_time(3_661_000), "01:01:01");
    assert_eq!(xml::parse_upnp_time_ms("0:03:45.500"), Some(225_500));
    assert_eq!(xml::parse_upnp_time_ms("00:01:30"), Some(90_000));
    assert_eq!(xml::parse_upnp_time_ms("NOT_IMPLEMENTED"), None);
}

#[test]
fn udn_is_deterministic_and_unique_per_device() {
    let a1 = derive_device_udn("dot2-a");
    let a2 = derive_device_udn("dot2-a");
    let b1 = derive_device_udn("dot2-b");
    assert_eq!(a1, a2);
    assert_ne!(a1, b1);
    assert_eq!(a1.len(), 36);
}

#[test]
fn ssdp_msearch_parsing_and_matching() {
    let pkt = b"M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 3\r\nST: urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n";
    let st = ssdp::parse_msearch_st(pkt).unwrap();
    assert_eq!(st, ssdp::NT_MEDIA_RENDERER);
    let udn = derive_device_udn("living");
    let matched = ssdp::matching_targets(&st, &udn);
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].0, ssdp::NT_MEDIA_RENDERER);
    assert!(matched[0].1.starts_with(&format!("uuid:{udn}::")));

    assert_eq!(ssdp::matching_targets("ssdp:all", &udn).len(), 6);
    assert!(ssdp::matching_targets("urn:unrelated:device:1", &udn).is_empty());
    assert!(ssdp::parse_msearch_st(b"NOTIFY * HTTP/1.1\r\n").is_none());
}

#[test]
fn dlna_url_and_gena_callback_ssrf_guards() {
    // LAN Music Assistant stream allowed in production.
    assert!(validate_dlna_url("http://192.168.1.10:8097/flow/abc.flac", false, 8930).is_ok());
    // Public HTTPS audio stream allowed.
    assert!(validate_dlna_url("https://stream.example.com/song.mp3", false, 8930).is_ok());
    // Loopback blocked in production, allowed in tests EXCEPT hm-core's own HTTP port.
    assert!(validate_dlna_url("http://127.0.0.1:8097/stream.wav", false, 8930).is_err());
    assert!(validate_dlna_url("http://127.0.0.1:8097/stream.wav", true, 8930).is_ok());
    assert!(validate_dlna_url("http://127.0.0.1:8930/api/v0/status", true, 8930).is_err());
    assert!(validate_dlna_url("http://localhost:8930/api/v0/status", true, 8930).is_err());
    assert!(validate_dlna_url("http://localhost.:8930/api/v0/status", true, 8930).is_err());
    assert!(validate_dlna_url("http://sub.localhost:8930/api/v0/status", true, 8930).is_err());
    // Non-HTTP and link-local metadata blocked.
    assert!(validate_dlna_url("file:///etc/passwd", true, 8930).is_err());
    assert!(validate_dlna_url("http://169.254.169.254/latest/meta-data/", true, 8930).is_err());
    assert!(validate_dlna_url("http://user:pass@192.168.1.10:8097/a.mp3", false, 8930).is_err());

    // GENA callbacks: LAN allowed, public IPs, userinfo, and self loopback port rejected.
    assert!(validate_gena_callback_url("http://192.168.1.10:41234/notify", false, 8930).is_ok());
    assert!(validate_gena_callback_url("http://8.8.8.8:80/notify", false, 8930).is_err());
    assert!(
        validate_gena_callback_url("http://u:p@192.168.1.10:41234/notify", false, 8930).is_err()
    );
    assert!(validate_gena_callback_url("http://127.0.0.1:8930/notify", true, 8930).is_err());
    assert!(validate_gena_callback_url("http://127.0.0.1:41234/notify", true, 8930).is_ok());
}

fn build_wav_bytes(rate: u32, duration_ms: u32) -> Vec<u8> {
    let samples = (rate as usize * duration_ms as usize) / 1000;
    let data_len = (samples * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..samples {
        let v: i16 = if (i / 16) % 2 == 0 { 1200 } else { -1200 };
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

async fn connect_mock_gateway(
    hub: Arc<crate::gateway::DeviceHub>,
    dev_id: &'static str,
    pcm_bytes_out: Arc<AtomicUsize>,
    plays_started: Arc<AtomicUsize>,
) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let h = hub.clone();
    tokio::spawn(async move {
        let (sock, _) = l.accept().await.unwrap();
        let _ = h.serve_connection_from(sock, Some(addr)).await;
    });
    let sock = TcpStream::connect(addr).await.unwrap();
    let (rd, mut wr) = sock.into_split();
    let hello = json!({
        "type": "hello",
        "protocol": 2,
        "min_protocol": 0,
        "gateway": format!("mock-{dev_id}"),
        "gateway_version": "2.6.4",
        "devices": [{
            "stable_id": dev_id,
            "model": "mock-speaker",
            "capabilities": ["audio_out", "stop", "play_stream", "volume"],
            "audio_profile": "mock"
        }]
    });
    wr.write_all(format!("{hello}\n").as_bytes()).await.unwrap();
    let mut lines = BufReader::new(rd).lines();
    for _ in 0..2 {
        let _ = lines.next_line().await.unwrap().unwrap();
    }
    tokio::spawn(async move {
        use base64::Engine;
        let wr = Arc::new(tokio::sync::Mutex::new(wr));
        let mut current_tid = String::new();
        let mut sent_streaming = false;
        let mut drain_task: Option<tokio::task::JoinHandle<()>> = None;
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match v["type"].as_str() {
                Some("play_begin") => {
                    if let Some(h) = drain_task.take() {
                        h.abort();
                    }
                    current_tid = v["task_id"].as_str().unwrap_or("").to_string();
                    sent_streaming = false;
                    plays_started.fetch_add(1, Ordering::SeqCst);
                    let ack = json!({"type":"play_receipt","task_id":current_tid,"stage":"accepted","ts":1});
                    let _ = wr
                        .lock()
                        .await
                        .write_all(format!("{ack}\n").as_bytes())
                        .await;
                }
                Some("play_chunk") => {
                    if let Some(b64) = v["audio_b64"].as_str() {
                        if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64) {
                            pcm_bytes_out.fetch_add(raw.len(), Ordering::SeqCst);
                        }
                    }
                    if !sent_streaming {
                        sent_streaming = true;
                        let st = json!({"type":"play_receipt","task_id":current_tid,"stage":"streaming","ts":2});
                        let _ = wr
                            .lock()
                            .await
                            .write_all(format!("{st}\n").as_bytes())
                            .await;
                    }
                }
                Some("play_end") => {
                    let tid = v["task_id"].as_str().unwrap_or(&current_tid).to_string();
                    let wr_c = wr.clone();
                    drain_task = Some(tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(350)).await;
                        let fin = json!({"type":"play_finished","device":dev_id,"task_id":tid,"played_ms":350,"consumed_ms":350,"progress_basis":"consumed","ts":3});
                        let _ = wr_c
                            .lock()
                            .await
                            .write_all(format!("{fin}\n").as_bytes())
                            .await;
                    }));
                }
                Some("stop") => {
                    if let Some(h) = drain_task.take() {
                        h.abort();
                    }
                    let tid = v["task_id"].as_str().unwrap_or("");
                    let ack = json!({"type":"stop_receipt","task_id":tid,"stage":"device_confirmed","ts":4});
                    let _ = wr
                        .lock()
                        .await
                        .write_all(format!("{ack}\n").as_bytes())
                        .await;
                }
                Some("volume_set") => {
                    let tid = v["task_id"].as_str().unwrap_or("");
                    let val = v["value"].as_f64().unwrap_or(0.5);
                    let ack = json!({"type":"volume_receipt","task_id":tid,"device":dev_id,"effective":val,"unit":"linear","stage":"device_confirmed","ts":5});
                    let _ = wr
                        .lock()
                        .await
                        .write_all(format!("{ack}\n").as_bytes())
                        .await;
                }
                _ => {}
            }
        }
    });
}

async fn soap_call(
    client: &reqwest::Client,
    base: &str,
    path: &str,
    service_type: &str,
    action: &str,
    inner_args: &str,
) -> (u16, String) {
    let envelope = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:{action} xmlns:u="{service_type}">{inner_args}</u:{action}></s:Body></s:Envelope>"#
    );
    let resp = client
        .post(format!("{base}{path}"))
        .header("content-type", "text/xml; charset=\"utf-8\"")
        .header("soapaction", format!("\"{service_type}#{action}\""))
        .body(envelope)
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap();
    (status, text)
}

#[tokio::test]
async fn dlna_full_lifecycle_soap_gena_volume_and_next_uri() {
    let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::new(
        store.clone(),
        PathBuf::from("/tmp"),
        MockInject::default(),
        None,
    );

    // Bind real TCP HTTP server so real ConnectInfo + custom SUBSCRIBE/UNSUBSCRIBE methods run.
    let core_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let core_addr = core_l.local_addr().unwrap();
    let base = format!("http://{core_addr}");
    std::env::set_var("HM_DLNA_SSDP_DISABLE", "1");
    state.dlna.start_background(state.clone(), core_addr);

    let app = router(state.clone());
    tokio::spawn(async move {
        let _ = axum::serve(
            core_l,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    // Configure device room/name & per-unit volume cap (0.70).
    state
        .config
        .save_device_meta("living", "客厅音箱", "客厅", "test")
        .unwrap();
    state
        .config
        .save_unit_acoustic_profile(
            "living",
            crate::config::UnitAcousticProfile {
                volume_cap: 0.70,
                ..Default::default()
            },
            "test",
        )
        .unwrap();

    // Connect fake gateway.
    let pcm_bytes = Arc::new(AtomicUsize::new(0));
    let plays_started = Arc::new(AtomicUsize::new(0));
    connect_mock_gateway(
        state.hub.clone(),
        "living",
        pcm_bytes.clone(),
        plays_started.clone(),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;

    let client = reqwest::Client::new();

    // 1. Default OFF: /dlna/living/device.xml returns 404.
    let r = client
        .get(format!("{base}/dlna/living/device.xml"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 404);

    // 2. Enable via management API PUT /api/v0/config/services/dlna.
    let r = client
        .put(format!("{base}/api/v0/config/services/dlna"))
        .json(&json!({"enabled": true, "name_prefix": "Home Mate"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["enabled"], true);
    assert_eq!(body["runtime"]["running"], true);
    assert_eq!(
        body["runtime"]["renderers"][0]["friendly_name"],
        "Home Mate · 客厅音箱"
    );

    // 3. Reject non-LAN public peer IP with 403 Forbidden through the actual HTTP router.
    let pub_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pub_addr = pub_l.local_addr().unwrap();
    let pub_app =
        router(state.clone()).layer(axum::Extension(axum::extract::ConnectInfo::<SocketAddr>(
            "8.8.8.8:44444".parse().unwrap(),
        )));
    tokio::spawn(async move {
        let _ = axum::serve(pub_l, pub_app).await;
    });
    let pub_resp = client
        .get(format!("http://{pub_addr}/dlna/living/device.xml"))
        .send()
        .await
        .unwrap();
    assert_eq!(pub_resp.status().as_u16(), 403);

    // 4. Fetch device.xml and all 3 SCPDs.
    let dev_xml = client
        .get(format!("{base}/dlna/living/device.xml"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(dev_xml.contains("urn:schemas-upnp-org:device:MediaRenderer:1"));
    assert!(dev_xml.contains("Home Mate · 客厅音箱"));
    assert!(dev_xml.contains(&format!("uuid:{}", derive_device_udn("living"))));

    for scpd_path in [
        "/dlna/living/avtransport/scpd.xml",
        "/dlna/living/rendering/scpd.xml",
        "/dlna/living/connmgr/scpd.xml",
    ] {
        let r = client
            .get(format!("{base}{scpd_path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200, "scpd {scpd_path} failed");
    }

    // 5. ConnectionManager::GetProtocolInfo advertises FLAC/WAV/MP3/AAC.
    let (st, proto_xml) = soap_call(
        &client,
        &base,
        "/dlna/living/connmgr/control",
        ssdp::NT_CONNECTION_MANAGER,
        "GetProtocolInfo",
        "",
    )
    .await;
    assert_eq!(st, 200);
    assert!(proto_xml.contains("audio/flac"));
    assert!(proto_xml.contains("audio/wav"));
    assert!(proto_xml.contains("audio/mpeg"));

    // 6. Start a real local WAV server + a real local GENA NOTIFY receiver.
    let wav_short = Arc::new(build_wav_bytes(24_000, 350));
    let wav_long = Arc::new(build_wav_bytes(24_000, 2_500));
    let gena_events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let gena_sink = gena_events.clone();
    let test_http = Router::new()
        .route(
            "/track1.wav",
            axum::routing::get({
                let w = wav_short.clone();
                move || {
                    let b = (*w).clone();
                    async move { ([("content-type", "audio/wav")], b) }
                }
            }),
        )
        .route(
            "/track2.wav",
            axum::routing::get({
                let w = wav_short.clone();
                move || {
                    let b = (*w).clone();
                    async move { ([("content-type", "audio/wav")], b) }
                }
            }),
        )
        .route(
            "/long.wav",
            axum::routing::get({
                let w = wav_long.clone();
                move || {
                    let b = (*w).clone();
                    async move { ([("content-type", "audio/wav")], b) }
                }
            }),
        )
        .route(
            "/notify",
            any(move |body: axum::body::Bytes| {
                let sink = gena_sink.clone();
                async move {
                    sink.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&body).to_string());
                    StatusCode::OK
                }
            }),
        );
    let media_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let media_addr = media_l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(media_l, test_http).await;
    });

    // 7. GENA SUBSCRIBE to AVTransport and verify initial SEQ:0 NOTIFY arrives.
    let sub_method = reqwest::Method::from_bytes(b"SUBSCRIBE").unwrap();
    let sub_resp = client
        .request(sub_method, format!("{base}/dlna/living/avtransport/event"))
        .header("callback", format!("<http://{media_addr}/notify>"))
        .header("nt", "upnp:event")
        .header("timeout", "Second-300")
        .send()
        .await
        .unwrap();
    assert_eq!(sub_resp.status().as_u16(), 200);
    let sid = sub_resp
        .headers()
        .get("sid")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(sid.starts_with("uuid:"));
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        gena_events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e.contains("STOPPED")),
        "expected initial GENA NOTIFY with STOPPED"
    );

    // 8. RenderingControl: SetVolume(100) clamps to unit volume_cap (70), SetMute toggles cleanly.
    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/living/rendering/control",
        ssdp::NT_RENDERING_CONTROL,
        "SetVolume",
        "<InstanceID>0</InstanceID><Channel>Master</Channel><DesiredVolume>100</DesiredVolume>",
    )
    .await;
    assert_eq!(st, 200);
    tokio::time::sleep(Duration::from_millis(60)).await;
    let (st, vol_xml) = soap_call(
        &client,
        &base,
        "/dlna/living/rendering/control",
        ssdp::NT_RENDERING_CONTROL,
        "GetVolume",
        "<InstanceID>0</InstanceID><Channel>Master</Channel>",
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(
        xml::extract_tag(&vol_xml, "CurrentVolume").as_deref(),
        Some("70")
    );

    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/living/rendering/control",
        ssdp::NT_RENDERING_CONTROL,
        "SetMute",
        "<InstanceID>0</InstanceID><Channel>Master</Channel><DesiredMute>1</DesiredMute>",
    )
    .await;
    assert_eq!(st, 200);
    let (st, mute_xml) = soap_call(
        &client,
        &base,
        "/dlna/living/rendering/control",
        ssdp::NT_RENDERING_CONTROL,
        "GetMute",
        "<InstanceID>0</InstanceID><Channel>Master</Channel>",
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(
        xml::extract_tag(&mute_xml, "CurrentMute").as_deref(),
        Some("1")
    );
    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/living/rendering/control",
        ssdp::NT_RENDERING_CONTROL,
        "SetMute",
        "<InstanceID>0</InstanceID><Channel>Master</Channel><DesiredMute>0</DesiredMute>",
    )
    .await;
    assert_eq!(st, 200);

    // 9. Play long track -> verify PLAYING + PCM delivered + Pause -> PAUSED_PLAYBACK -> Stop -> STOPPED.
    let long_url = format!("http://{media_addr}/long.wav");
    let didl = xml::xml_escape(
        r#"<DIDL-Lite xmlns:dc="http://purl.org/dc/elements/1.1/"><item><dc:title>Long Song</dc:title><res duration="00:00:02">http://x</res></item></DIDL-Lite>"#,
    );
    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/living/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "SetAVTransportURI",
        &format!("<InstanceID>0</InstanceID><CurrentURI>{long_url}</CurrentURI><CurrentURIMetaData>{didl}</CurrentURIMetaData>"),
    )
    .await;
    assert_eq!(st, 200);

    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/living/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "Play",
        "<InstanceID>0</InstanceID><Speed>1</Speed>",
    )
    .await;
    assert_eq!(st, 200);
    assert!(
        pcm_bytes.load(Ordering::SeqCst) > 0,
        "real PCM must reach gateway"
    );

    let (st, info_xml) = soap_call(
        &client,
        &base,
        "/dlna/living/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "GetTransportInfo",
        "<InstanceID>0</InstanceID>",
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(
        xml::extract_tag(&info_xml, "CurrentTransportState").as_deref(),
        Some("PLAYING")
    );

    let (st, pos_xml) = soap_call(
        &client,
        &base,
        "/dlna/living/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "GetPositionInfo",
        "<InstanceID>0</InstanceID>",
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(
        xml::extract_tag(&pos_xml, "TrackURI").as_deref(),
        Some(long_url.as_str())
    );
    assert_eq!(
        xml::extract_tag(&pos_xml, "TrackDuration").as_deref(),
        Some("00:00:02")
    );

    // Seek (REL_TIME) restarts stream cleanly and GENA SID renewal succeeds.
    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/living/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "Seek",
        "<InstanceID>0</InstanceID><Unit>REL_TIME</Unit><Target>00:00:01</Target>",
    )
    .await;
    assert_eq!(st, 200);
    let renew_resp = client
        .request(
            reqwest::Method::from_bytes(b"SUBSCRIBE").unwrap(),
            format!("{base}/dlna/living/avtransport/event"),
        )
        .header("sid", &sid)
        .header("timeout", "Second-600")
        .send()
        .await
        .unwrap();
    assert_eq!(renew_resp.status().as_u16(), 200);
    assert_eq!(
        renew_resp
            .headers()
            .get("sid")
            .and_then(|v| v.to_str().ok()),
        Some(sid.as_str())
    );

    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/living/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "Pause",
        "<InstanceID>0</InstanceID>",
    )
    .await;
    assert_eq!(st, 200);
    let (_, info_xml) = soap_call(
        &client,
        &base,
        "/dlna/living/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "GetTransportInfo",
        "<InstanceID>0</InstanceID>",
    )
    .await;
    assert_eq!(
        xml::extract_tag(&info_xml, "CurrentTransportState").as_deref(),
        Some("PAUSED_PLAYBACK")
    );

    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/living/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "Stop",
        "<InstanceID>0</InstanceID>",
    )
    .await;
    assert_eq!(st, 200);
    let (_, info_xml) = soap_call(
        &client,
        &base,
        "/dlna/living/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "GetTransportInfo",
        "<InstanceID>0</InstanceID>",
    )
    .await;
    assert_eq!(
        xml::extract_tag(&info_xml, "CurrentTransportState").as_deref(),
        Some("STOPPED")
    );

    // 10. SetAVTransportURI (short track1) + SetNextAVTransportURI (short track2) -> Play -> auto-advances!
    let plays_before = plays_started.load(Ordering::SeqCst);
    let track1_url = format!("http://{media_addr}/track1.wav");
    let track2_url = format!("http://{media_addr}/track2.wav");
    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/living/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "SetAVTransportURI",
        &format!("<InstanceID>0</InstanceID><CurrentURI>{track1_url}</CurrentURI><CurrentURIMetaData></CurrentURIMetaData>"),
    )
    .await;
    assert_eq!(st, 200);
    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/living/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "SetNextAVTransportURI",
        &format!("<InstanceID>0</InstanceID><NextURI>{track2_url}</NextURI><NextURIMetaData></NextURIMetaData>"),
    )
    .await;
    assert_eq!(st, 200);
    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/living/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "Play",
        "<InstanceID>0</InstanceID><Speed>1</Speed>",
    )
    .await;
    assert_eq!(st, 200);

    // Wait up to 3 seconds for track1 to finish naturally and auto-advance to track2.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while plays_started.load(Ordering::SeqCst) < plays_before + 2
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        plays_started.load(Ordering::SeqCst) >= plays_before + 2,
        "expected SetNextAVTransportURI auto-advance to play track2"
    );

    // Unsubscribe cleanly.
    let unsub_method = reqwest::Method::from_bytes(b"UNSUBSCRIBE").unwrap();
    let unsub_resp = client
        .request(
            unsub_method,
            format!("{base}/dlna/living/avtransport/event"),
        )
        .header("sid", &sid)
        .send()
        .await
        .unwrap();
    assert_eq!(unsub_resp.status().as_u16(), 200);
}

#[tokio::test]
async fn dlna_config_export_import_and_history_restore_roundtrip() {
    let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::new(
        store.clone(),
        PathBuf::from("/tmp"),
        MockInject::default(),
        None,
    );

    assert!(!state.config.dlna().unwrap().enabled);
    state
        .config
        .save_dlna(
            crate::config::DlnaConfig {
                enabled: true,
                name_prefix: "MyRoom".into(),
            },
            "console",
        )
        .unwrap();

    let exported = crate::api::build_config_document(&state, false).unwrap();
    assert_eq!(exported["dlna"]["enabled"], true);
    assert_eq!(exported["dlna"]["name_prefix"], "MyRoom");

    // Disable and re-import the exported document.
    state
        .config
        .save_dlna(
            crate::config::DlnaConfig {
                enabled: false,
                name_prefix: String::new(),
            },
            "console",
        )
        .unwrap();
    assert!(!state.config.dlna().unwrap().enabled);

    let import_body: crate::api::ConfigImportBody = serde_json::from_value(exported).unwrap();
    let outcome = crate::api::apply_config_import(&state, import_body, "import")
        .await
        .unwrap();
    assert!(outcome.applied.iter().any(|s| s == "dlna"));
    let restored = state.config.dlna().unwrap();
    assert!(restored.enabled);
    assert_eq!(restored.name_prefix, "MyRoom");

    // Verify invalid prefix is rejected cleanly.
    let bad = state.config.save_dlna(
        crate::config::DlnaConfig {
            enabled: true,
            name_prefix: "a\nb".into(),
        },
        "console",
    );
    assert!(bad.is_err());

    // Exercise real HTTP config history restore for scope "dlna".
    let core_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let core_addr = core_l.local_addr().unwrap();
    let app = router(state.clone());
    tokio::spawn(async move {
        let _ = axum::serve(
            core_l,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    let client = reqwest::Client::new();
    let hist: Value = client
        .get(format!("http://{core_addr}/api/v0/config/history?limit=20"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let disabled_entry_id = hist["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["scope"] == "dlna" && e["payload"]["enabled"] == false)
        .and_then(|e| e["id"].as_i64())
        .expect("expected dlna disabled history row");

    let restore_resp = client
        .post(format!(
            "http://{core_addr}/api/v0/config/history/{disabled_entry_id}/restore"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(restore_resp.status().as_u16(), 200);
    let restore_body: Value = restore_resp.json().await.unwrap();
    assert_eq!(restore_body["state"], "applied");
    assert_eq!(restore_body["scope"], "dlna");
    assert!(!state.config.dlna().unwrap().enabled);
}

#[tokio::test]
async fn dlna_management_api_requires_bearer_even_under_lan_exempt() {
    let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
    let state = AppState::new(
        store.clone(),
        PathBuf::from("/tmp"),
        MockInject::default(),
        None,
    );
    let token = state.auth.provision("test-owner").unwrap();
    state.auth.set_lan_gateway_exempt(true).unwrap();

    // Serve router simulating a LAN peer (192.168.1.55) under lan_gateway_exempt=true.
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = router(state.clone()).layer(axum::Extension(
        axum::extract::ConnectInfo::<SocketAddr>("192.168.1.55:40000".parse().unwrap()),
    ));
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    let client = reqwest::Client::new();

    // Unauthenticated LAN GET & PUT must be rejected with 401.
    let r_get = client
        .get(format!("http://{addr}/api/v0/config/services/dlna"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_get.status().as_u16(), 401);

    let r_put = client
        .put(format!("http://{addr}/api/v0/config/services/dlna"))
        .json(&json!({"enabled": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_put.status().as_u16(), 401);
    assert!(!state.config.dlna().unwrap().enabled);

    // Valid Bearer token succeeds.
    let r_ok = client
        .put(format!("http://{addr}/api/v0/config/services/dlna"))
        .header("authorization", format!("Bearer {token}"))
        .json(&json!({"enabled": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_ok.status().as_u16(), 200);
    assert!(state.config.dlna().unwrap().enabled);
}

#[tokio::test]
async fn dlna_redirect_ssrf_to_metadata_and_self_loopback_is_rejected() {
    let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::new(
        store.clone(),
        PathBuf::from("/tmp"),
        MockInject::default(),
        None,
    );

    let core_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let core_addr = core_l.local_addr().unwrap();
    let base = format!("http://{core_addr}");
    std::env::set_var("HM_DLNA_SSDP_DISABLE", "1");
    state.dlna.start_background(state.clone(), core_addr);
    let app = router(state.clone());
    tokio::spawn(async move {
        let _ = axum::serve(
            core_l,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    state
        .config
        .save_dlna(
            crate::config::DlnaConfig {
                enabled: true,
                name_prefix: String::new(),
            },
            "test",
        )
        .unwrap();

    let pcm_bytes = Arc::new(AtomicUsize::new(0));
    let plays_started = Arc::new(AtomicUsize::new(0));
    connect_mock_gateway(
        state.hub.clone(),
        "ssrf-dev",
        pcm_bytes.clone(),
        plays_started.clone(),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;

    let self_target = format!("http://127.0.0.1:{}/api/v0/status", core_addr.port());
    let redir_app = Router::new()
        .route(
            "/redir-metadata",
            axum::routing::get(|| async {
                (
                    StatusCode::FOUND,
                    [("location", "http://169.254.169.254/latest/meta-data/")],
                )
            }),
        )
        .route(
            "/redir-self",
            axum::routing::get(move || {
                let target = self_target.clone();
                async move { (StatusCode::FOUND, [("location", target)]) }
            }),
        );
    let redir_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redir_addr = redir_l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(redir_l, redir_app).await;
    });

    let client = reqwest::Client::new();
    for path in ["/redir-metadata", "/redir-self"] {
        let uri = format!("http://{redir_addr}{path}");
        let (st, _) = soap_call(
            &client,
            &base,
            "/dlna/ssrf-dev/avtransport/control",
            ssdp::NT_AV_TRANSPORT,
            "SetAVTransportURI",
            &format!("<InstanceID>0</InstanceID><CurrentURI>{uri}</CurrentURI><CurrentURIMetaData></CurrentURIMetaData>"),
        )
        .await;
        assert_eq!(st, 200);
        let (play_st, play_body) = soap_call(
            &client,
            &base,
            "/dlna/ssrf-dev/avtransport/control",
            ssdp::NT_AV_TRANSPORT,
            "Play",
            "<InstanceID>0</InstanceID><Speed>1</Speed>",
        )
        .await;
        assert_eq!(
            play_st, 500,
            "redirect {path} must fail SOAP Play with 500, got: {play_body}"
        );
    }
    assert_eq!(pcm_bytes.load(Ordering::SeqCst), 0);
    assert_eq!(plays_started.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn dlna_ssdp_msearch_silent_when_disabled_and_responds_when_enabled() {
    let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::new(
        store.clone(),
        PathBuf::from("/tmp"),
        MockInject::default(),
        None,
    );

    let core_addr: SocketAddr = "127.0.0.1:19876".parse().unwrap();
    state.dlna.set_http_port(core_addr.port());
    let probe_udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let ssdp_port = probe_udp.local_addr().unwrap().port();
    drop(probe_udp);
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    *crate::lock_or_recover(&state.dlna.ssdp_tx, "dlna.ssdp_tx") = Some(tx);
    ssdp::spawn_ssdp_loop(state.clone(), core_addr, ssdp_port, rx);
    tokio::time::sleep(Duration::from_millis(80)).await;

    let pcm = Arc::new(AtomicUsize::new(0));
    let plays = Arc::new(AtomicUsize::new(0));
    connect_mock_gateway(state.hub.clone(), "ssdp-dev", pcm, plays).await;
    tokio::time::sleep(Duration::from_millis(80)).await;

    let client_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let msearch = format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: 127.0.0.1:{ssdp_port}\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n"
    );

    // Disabled by default -> M-SEARCH receives no reply.
    client_sock
        .send_to(msearch.as_bytes(), ("127.0.0.1", ssdp_port))
        .await
        .unwrap();
    let mut buf = [0u8; 2048];
    let silent =
        tokio::time::timeout(Duration::from_millis(200), client_sock.recv_from(&mut buf)).await;
    assert!(
        silent.is_err(),
        "SSDP must stay silent when DLNA is disabled"
    );

    // Enable DLNA -> M-SEARCH returns LOCATION for ssdp-dev.
    state
        .config
        .save_dlna(
            crate::config::DlnaConfig {
                enabled: true,
                name_prefix: "Home Mate".into(),
            },
            "test",
        )
        .unwrap();
    state.dlna.reconcile_config();
    client_sock
        .send_to(msearch.as_bytes(), ("127.0.0.1", ssdp_port))
        .await
        .unwrap();
    let (n, _) = tokio::time::timeout(Duration::from_secs(2), client_sock.recv_from(&mut buf))
        .await
        .expect("expected SSDP M-SEARCH reply when enabled")
        .unwrap();
    let reply = String::from_utf8_lossy(&buf[..n]);
    assert!(reply.contains("HTTP/1.1 200 OK"));
    assert!(reply.contains("/dlna/ssdp-dev/device.xml"));
}

#[tokio::test]
async fn dlna_voice_pause_and_resume_notify_gena_subscribers() {
    let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::new(
        store.clone(),
        PathBuf::from("/tmp"),
        MockInject::default(),
        None,
    );

    let core_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let core_addr = core_l.local_addr().unwrap();
    let base = format!("http://{core_addr}");
    std::env::set_var("HM_DLNA_SSDP_DISABLE", "1");
    state.dlna.start_background(state.clone(), core_addr);
    let app = router(state.clone());
    tokio::spawn(async move {
        let _ = axum::serve(
            core_l,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    state
        .config
        .save_dlna(
            crate::config::DlnaConfig {
                enabled: true,
                name_prefix: "VoiceTest".into(),
            },
            "test",
        )
        .unwrap();

    let pcm_bytes = Arc::new(AtomicUsize::new(0));
    let plays_started = Arc::new(AtomicUsize::new(0));
    connect_mock_gateway(
        state.hub.clone(),
        "study",
        pcm_bytes.clone(),
        plays_started.clone(),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;

    let wav_long = Arc::new(build_wav_bytes(24_000, 3_000));
    let gena_events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let gena_sink = gena_events.clone();
    let media_app = Router::new()
        .route(
            "/stream.wav",
            axum::routing::get({
                let w = wav_long.clone();
                move || {
                    let b = (*w).clone();
                    async move { ([("content-type", "audio/wav")], b) }
                }
            }),
        )
        .route(
            "/notify",
            any(move |body: axum::body::Bytes| {
                let sink = gena_sink.clone();
                async move {
                    sink.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&body).to_string());
                    StatusCode::OK
                }
            }),
        );
    let media_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let media_addr = media_l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(media_l, media_app).await;
    });

    let client = reqwest::Client::new();
    let sub_method = reqwest::Method::from_bytes(b"SUBSCRIBE").unwrap();
    let sub_resp = client
        .request(sub_method, format!("{base}/dlna/study/avtransport/event"))
        .header("callback", format!("<http://{media_addr}/notify>"))
        .header("nt", "upnp:event")
        .header("timeout", "Second-300")
        .send()
        .await
        .unwrap();
    assert_eq!(sub_resp.status().as_u16(), 200);

    let stream_url = format!("http://{media_addr}/stream.wav");
    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/study/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "SetAVTransportURI",
        &format!("<InstanceID>0</InstanceID><CurrentURI>{stream_url}</CurrentURI><CurrentURIMetaData></CurrentURIMetaData>"),
    )
    .await;
    assert_eq!(st, 200);
    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/study/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "Play",
        "<InstanceID>0</InstanceID><Speed>1</Speed>",
    )
    .await;
    assert_eq!(st, 200);

    // Simulate voice wake takeover pausing media directly through MusicRuntime.
    let paused = state.music.pause_now("study", "wake_takeover");
    assert!(paused.is_some());
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        gena_events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e.contains("PAUSED_PLAYBACK")),
        "voice pause must push GENA PAUSED_PLAYBACK to Music Assistant"
    );

    // Resume via voice/media control and verify PLAYING returns.
    let res = state
        .music
        .control("study", "resume", Some("media"))
        .await
        .unwrap();
    assert!(res.confirmed);
    let (_, info_xml) = soap_call(
        &client,
        &base,
        "/dlna/study/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "GetTransportInfo",
        "<InstanceID>0</InstanceID>",
    )
    .await;
    assert_eq!(
        xml::extract_tag(&info_xml, "CurrentTransportState").as_deref(),
        Some("PLAYING")
    );
}

#[tokio::test]
async fn dlna_two_online_gateways_play_and_control_independently() {
    let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::new(
        store.clone(),
        PathBuf::from("/tmp"),
        MockInject::default(),
        None,
    );

    let core_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let core_addr = core_l.local_addr().unwrap();
    let base = format!("http://{core_addr}");
    std::env::set_var("HM_DLNA_SSDP_DISABLE", "1");
    state.dlna.start_background(state.clone(), core_addr);
    let app = router(state.clone());
    tokio::spawn(async move {
        let _ = axum::serve(
            core_l,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    state
        .config
        .save_dlna(
            crate::config::DlnaConfig {
                enabled: true,
                name_prefix: "Home Mate".into(),
            },
            "test",
        )
        .unwrap();
    state
        .config
        .save_device_meta("room-a", "客厅", "客厅", "test")
        .unwrap();
    state
        .config
        .save_device_meta("room-b", "卧室", "卧室", "test")
        .unwrap();

    let pcm_a = Arc::new(AtomicUsize::new(0));
    let plays_a = Arc::new(AtomicUsize::new(0));
    let pcm_b = Arc::new(AtomicUsize::new(0));
    let plays_b = Arc::new(AtomicUsize::new(0));
    connect_mock_gateway(state.hub.clone(), "room-a", pcm_a.clone(), plays_a.clone()).await;
    connect_mock_gateway(state.hub.clone(), "room-b", pcm_b.clone(), plays_b.clone()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let wav_long = Arc::new(build_wav_bytes(24_000, 3_000));
    let media_app = Router::new().route(
        "/song.wav",
        axum::routing::get({
            let w = wav_long.clone();
            move || {
                let b = (*w).clone();
                async move { ([("content-type", "audio/wav")], b) }
            }
        }),
    );
    let media_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let media_addr = media_l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(media_l, media_app).await;
    });

    let client = reqwest::Client::new();
    let status: Value = client
        .get(format!("{base}/api/v0/config/services/dlna"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let renderers = status["runtime"]["renderers"].as_array().unwrap();
    assert_eq!(renderers.len(), 2);
    assert_ne!(renderers[0]["udn"], renderers[1]["udn"]);

    // Play ONLY on room-b (secondary gateway) — room-a must receive zero PCM and stay STOPPED.
    let url = format!("http://{media_addr}/song.wav");
    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/room-b/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "SetAVTransportURI",
        &format!("<InstanceID>0</InstanceID><CurrentURI>{url}</CurrentURI><CurrentURIMetaData></CurrentURIMetaData>"),
    )
    .await;
    assert_eq!(st, 200);
    let (st, _) = soap_call(
        &client,
        &base,
        "/dlna/room-b/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "Play",
        "<InstanceID>0</InstanceID><Speed>1</Speed>",
    )
    .await;
    assert_eq!(st, 200);
    assert!(pcm_b.load(Ordering::SeqCst) > 0);
    assert_eq!(pcm_a.load(Ordering::SeqCst), 0);
    assert_eq!(plays_a.load(Ordering::SeqCst), 0);

    let (_, state_a) = soap_call(
        &client,
        &base,
        "/dlna/room-a/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "GetTransportInfo",
        "<InstanceID>0</InstanceID>",
    )
    .await;
    let (_, state_b) = soap_call(
        &client,
        &base,
        "/dlna/room-b/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "GetTransportInfo",
        "<InstanceID>0</InstanceID>",
    )
    .await;
    assert_eq!(
        xml::extract_tag(&state_a, "CurrentTransportState").as_deref(),
        Some("STOPPED")
    );
    assert_eq!(
        xml::extract_tag(&state_b, "CurrentTransportState").as_deref(),
        Some("PLAYING")
    );

    // Stop room-a must NOT stop room-b.
    let _ = soap_call(
        &client,
        &base,
        "/dlna/room-a/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "Stop",
        "<InstanceID>0</InstanceID>",
    )
    .await;
    let (_, state_b_after) = soap_call(
        &client,
        &base,
        "/dlna/room-b/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "GetTransportInfo",
        "<InstanceID>0</InstanceID>",
    )
    .await;
    assert_eq!(
        xml::extract_tag(&state_b_after, "CurrentTransportState").as_deref(),
        Some("PLAYING")
    );

    // Clean stop room-b.
    let _ = soap_call(
        &client,
        &base,
        "/dlna/room-b/avtransport/control",
        ssdp::NT_AV_TRANSPORT,
        "Stop",
        "<InstanceID>0</InstanceID>",
    )
    .await;
}

#[test]
fn device_description_xml_includes_dlna_dmr_1_50() {
    let udn = derive_device_udn("living-r1");
    let xml_doc = xml::device_description_xml(
        &udn,
        "Home Mate Living",
        "Home Mate",
        "living-r1",
        "/dlna/living-r1",
    );
    assert!(
        xml_doc.contains(r#"xmlns="urn:schemas-upnp-org:device-1-0""#),
        "missing UPnP root namespace"
    );
    assert!(
        xml_doc.contains(r#"xmlns:dlna="urn:schemas-dlna-org:device-1-0""#),
        "missing DLNA namespace on <root>"
    );
    assert!(
        xml_doc.contains("<dlna:X_DLNADOC>DMR-1.50</dlna:X_DLNADOC>"),
        "missing DMR-1.50 declaration"
    );
    assert!(xml_doc.contains("<major>1</major>"));
    assert!(xml_doc.contains("<minor>0</minor>"));
    assert!(xml_doc.contains("<friendlyName>Home Mate Living</friendlyName>"));
    assert!(xml_doc.contains(&format!("<UDN>uuid:{udn}</UDN>")));
    assert!(xml_doc.contains("<controlURL>/dlna/living-r1/avtransport/control</controlURL>"));
}

#[tokio::test]
async fn ssdp_notify_interval_and_double_burst_helper() {
    assert_eq!(ssdp::SSDP_NOTIFY_REFRESH_SECS, 60);
    assert_eq!(ssdp::SSDP_DOUBLE_NOTIFY_DELAY, Duration::from_millis(100));
    for _ in 0..16 {
        let interval = ssdp::next_notify_interval();
        assert!(
            interval >= Duration::from_secs(60)
                && interval
                    <= Duration::from_secs(60)
                        + Duration::from_millis(ssdp::SSDP_NOTIFY_JITTER_MAX_MS),
            "unexpected jittered notify interval: {interval:?}"
        );
    }

    let rx_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let dest = rx_sock.local_addr().unwrap();
    let tx_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let udn = derive_device_udn("burst-dev");

    let start = tokio::time::Instant::now();
    let send_task = tokio::spawn(async move {
        ssdp::send_alive_double_burst_to(
            &tx_sock,
            dest,
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            8930,
            "burst-dev",
            &udn,
        )
        .await;
    });

    let mut received = Vec::new();
    let mut times = Vec::new();
    let mut buf = [0u8; 2048];
    for _ in 0..12 {
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), rx_sock.recv_from(&mut buf))
            .await
            .expect("expected 12 ssdp:alive packets across 2 bursts")
            .unwrap();
        times.push(start.elapsed());
        received.push(String::from_utf8_lossy(&buf[..n]).to_string());
    }
    send_task.await.unwrap();

    assert_eq!(received.len(), 12);
    assert!(received.iter().all(|p| p.contains("NTS: ssdp:alive")));
    assert!(received
        .iter()
        .all(|p| p.contains("/dlna/burst-dev/device.xml")));
    // First 6 packets arrive immediately; packets 7..12 arrive after ~100ms delay.
    let gap = times[6].saturating_sub(times[5]);
    assert!(
        gap >= Duration::from_millis(75),
        "expected >=75ms spacing between double-notify bursts, got {gap:?}"
    );
}

#[tokio::test]
async fn dlna_ssdp_loop_emits_double_notify_on_enable_and_device_join() {
    let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
    store.allow_loopback_public_for_test();
    let state = AppState::new(
        store.clone(),
        PathBuf::from("/tmp"),
        MockInject::default(),
        None,
    );

    let core_addr: SocketAddr = "127.0.0.1:19877".parse().unwrap();
    state.dlna.set_http_port(core_addr.port());
    let notify_rx = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let notify_dest = notify_rx.local_addr().unwrap();

    let probe_udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let ssdp_port = probe_udp.local_addr().unwrap().port();
    drop(probe_udp);
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    *crate::lock_or_recover(&state.dlna.ssdp_tx, "dlna.ssdp_tx") = Some(tx.clone());
    ssdp::spawn_ssdp_loop_with_notify_dest(state.clone(), core_addr, ssdp_port, notify_dest, rx);
    tokio::time::sleep(Duration::from_millis(60)).await;

    let pcm = Arc::new(AtomicUsize::new(0));
    let plays = Arc::new(AtomicUsize::new(0));
    connect_mock_gateway(state.hub.clone(), "double-a", pcm, plays).await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    // Enable DLNA -> ReconcileEnabled emits 2 bursts (12 ssdp:alive packets) spaced ~100ms apart.
    state
        .config
        .save_dlna(
            crate::config::DlnaConfig {
                enabled: true,
                name_prefix: "Home Mate".into(),
            },
            "test",
        )
        .unwrap();
    let t0 = tokio::time::Instant::now();
    state.dlna.reconcile_config();

    let mut packets = Vec::new();
    let mut times = Vec::new();
    let mut buf = [0u8; 2048];
    for _ in 0..12 {
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), notify_rx.recv_from(&mut buf))
            .await
            .expect("expected 12 ssdp:alive packets on enable")
            .unwrap();
        times.push(t0.elapsed());
        packets.push(String::from_utf8_lossy(&buf[..n]).to_string());
    }
    assert!(packets
        .iter()
        .all(|p| p.contains("NTS: ssdp:alive") && p.contains("/dlna/double-a/device.xml")));
    let gap = times[6].saturating_sub(times[5]);
    assert!(
        gap >= Duration::from_millis(75),
        "expected >=75ms spacing between startup double-notify bursts, got {gap:?}"
    );

    // DeviceJoined also emits 2 bursts (12 packets) spaced ~100ms apart.
    let t1 = tokio::time::Instant::now();
    tx.send(SsdpCommand::DeviceJoined("double-b".to_string()))
        .await
        .unwrap();
    let mut joined_packets = Vec::new();
    let mut joined_times = Vec::new();
    for _ in 0..12 {
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), notify_rx.recv_from(&mut buf))
            .await
            .expect("expected 12 ssdp:alive packets on DeviceJoined")
            .unwrap();
        joined_times.push(t1.elapsed());
        joined_packets.push(String::from_utf8_lossy(&buf[..n]).to_string());
    }
    assert!(joined_packets
        .iter()
        .all(|p| p.contains("NTS: ssdp:alive") && p.contains("/dlna/double-b/device.xml")));
    let join_gap = joined_times[6].saturating_sub(joined_times[5]);
    assert!(
        join_gap >= Duration::from_millis(75),
        "expected >=75ms spacing between DeviceJoined double-notify bursts, got {join_gap:?}"
    );

    // DeviceLeft cancels a queued second burst before it fires (zero stray ssdp:alive).
    let udn_c = derive_device_udn("double-c");
    tx.send(SsdpCommand::DeviceJoined("double-c".to_string()))
        .await
        .unwrap();
    for _ in 0..6 {
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), notify_rx.recv_from(&mut buf))
            .await
            .expect("expected first 6 ssdp:alive packets for double-c")
            .unwrap();
        let pkt = String::from_utf8_lossy(&buf[..n]);
        assert!(pkt.contains("NTS: ssdp:alive") && pkt.contains("/dlna/double-c/device.xml"));
    }
    tx.send(SsdpCommand::DeviceLeft("double-c".to_string()))
        .await
        .unwrap();
    let mut left_byebyes = Vec::new();
    for _ in 0..6 {
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), notify_rx.recv_from(&mut buf))
            .await
            .expect("expected 6 ssdp:byebye packets on DeviceLeft")
            .unwrap();
        left_byebyes.push(String::from_utf8_lossy(&buf[..n]).to_string());
    }
    assert!(left_byebyes
        .iter()
        .all(|p| p.contains("NTS: ssdp:byebye") && p.contains(&format!("uuid:{udn_c}"))));
    let stray =
        tokio::time::timeout(Duration::from_millis(220), notify_rx.recv_from(&mut buf)).await;
    assert!(
        stray.is_err(),
        "DeviceLeft must cancel queued second ssdp:alive burst"
    );

    // Disabling emits all 6 ssdp:byebye packets for double-a cleanly.
    let udn_a = derive_device_udn("double-a");
    state
        .config
        .save_dlna(
            crate::config::DlnaConfig {
                enabled: false,
                name_prefix: "Home Mate".into(),
            },
            "test",
        )
        .unwrap();
    state.dlna.reconcile_config();
    let mut disable_byebyes = Vec::new();
    for _ in 0..6 {
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), notify_rx.recv_from(&mut buf))
            .await
            .expect("expected 6 ssdp:byebye packets on disable")
            .unwrap();
        disable_byebyes.push(String::from_utf8_lossy(&buf[..n]).to_string());
    }
    assert!(disable_byebyes
        .iter()
        .all(|p| p.contains("NTS: ssdp:byebye") && p.contains(&format!("uuid:{udn_a}"))));
}
