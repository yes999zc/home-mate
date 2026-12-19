//! Where a track comes from: the household library (Subsonic/OpenSubsonic) and
//! the online service (`music-svc/v1`).
//!
//! Search and fetch only — what to do with a stream (decode, push, confirm)
//! belongs to `decode.rs` and `session.rs`. The `binding` on every `Track` ties
//! an id to the connection that returned it, so an id from another server or
//! account is never fetched from this one.

use crate::config::{MusicConfig, MusicConnection};
use crate::tool::http::{
    open_guarded_stream, read_bounded, read_prefix, reject_self_core_loopback,
    validate_outbound_url, GuardedStreamError, GuardedStreamOptions, OutboundPolicy,
};
use md5::{Digest, Md5};
use serde_json::Value;
use std::time::Duration;

use super::{MusicError, Secrets, Source, Track, MAX_BODY};

const MAX_ERROR_BODY: usize = 8 * 1024;
const MAX_ERROR_MESSAGE_CHARS: usize = 200;
const MAX_MEDIA_TYPE_LEN: usize = 64;
const ONLINE_STREAM_MAX_HOPS: usize = 3;
pub(super) const HEALTH_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
pub(super) const SEARCH_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
pub(super) const STREAM_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const STREAM_PROBE_BYTES: usize = 4096;

// --- Subsonic (library) ----------------------------------------------------

pub(super) fn subsonic_auth(conn: &MusicConnection, secret: &str) -> Result<String, MusicError> {
    let salt = format!(
        "{:x}",
        Md5::digest(format!("{}-{}", crate::id::now_ms(), crate::id::next("S")))
    );
    let token = format!("{:x}", Md5::digest(format!("{secret}{salt}")));
    let mut url = String::new();
    let base = conn.endpoint.trim_end_matches('/');
    url.push_str(base);
    url.push_str("/rest/");
    Ok(format!(
        "u={}&t={}&s={}&v=1.16.1&c=home-mate&f=json",
        urlencoding(&conn.user),
        token,
        salt
    ))
}

/// Minimal percent-encoding for query VALUES (the Subsonic query carries
/// user text: spaces, 中文, & and friends).
fn urlencoding(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn subsonic_url(
    conn: &MusicConnection,
    secret: &str,
    endpoint: &str,
    params: &[(&str, String)],
) -> Result<String, MusicError> {
    let auth = subsonic_auth(conn, secret)?;
    let base = conn.endpoint.trim_end_matches('/');
    let extra: Vec<String> = params
        .iter()
        .map(|(k, v)| format!("{}={}", k, urlencoding(v)))
        .collect();
    let mut url = format!("{base}/rest/{endpoint}.view?{auth}");
    for e in extra {
        url.push('&');
        url.push_str(&e);
    }
    Ok(url)
}

fn binding(conn: &MusicConnection) -> String {
    format!("{}|{}", conn.endpoint.trim_end_matches('/'), conn.user)
}

pub(super) fn valid_library_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Minimal percent-encoding for a single RFC 3986 path segment (`/v1/stream/{id}`).
/// Preserves unreserved bytes and `:` (e.g. `"trk:abc-01"`) while encoding `%`,
/// delimiters, and non-ASCII UTF-8 bytes so an opaque track ID can never smuggle
/// extra path segments or `%2e%2e` traversal sequences.
pub(super) fn encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b':' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub(super) fn valid_online_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id != "."
        && !id.contains("..")
        && !id.chars().any(|c| {
            matches!(c, '%' | '/' | '\\' | '?' | '#') || c.is_whitespace() || c.is_control()
        })
}

async fn body_limited(resp: reqwest::Response) -> Result<Value, MusicError> {
    let bytes = read_bounded(resp, MAX_BODY)
        .await
        .map_err(|_| MusicError::Response)?;
    serde_json::from_slice(&bytes).map_err(|_| MusicError::Response)
}

/// Extract and normalize the base MIME type before `;` (trimmed, ASCII-lowercase).
pub(super) fn base_media_type(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let raw = headers.get(reqwest::header::CONTENT_TYPE)?.to_str().ok()?;
    let base = raw.split(';').next().unwrap_or("").trim();
    if base.is_empty() {
        return None;
    }
    Some(base.to_ascii_lowercase())
}

/// Sanitize a media type for logs/diagnostics: ASCII token/slash/plus/dot/dash
/// characters only, capped to 64 bytes, zero URLs/control chars/secrets.
pub(super) fn sanitize_media_type(raw: &str) -> String {
    raw.bytes()
        .filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'+' | b'.' | b'_'))
        .take(MAX_MEDIA_TYPE_LEN)
        .map(|b| b as char)
        .collect()
}

pub(super) fn is_forbidden_stream_media_type(base_lower: &str) -> bool {
    base_lower.starts_with("text/")
        || base_lower == "application/json"
        || base_lower.ends_with("+json")
        || matches!(
            base_lower,
            "application/xml"
                | "application/xhtml+xml"
                | "application/vnd.apple.mpegurl"
                | "application/x-mpegurl"
                | "audio/mpegurl"
                | "audio/x-mpegurl"
        )
}

pub(super) fn validate_stream_content_type(
    headers: &reqwest::header::HeaderMap,
) -> Result<(), MusicError> {
    if let Some(base) = base_media_type(headers) {
        if is_forbidden_stream_media_type(&base) {
            return Err(MusicError::StreamInvalid {
                media_type: sanitize_media_type(&base),
            });
        }
    }
    Ok(())
}

fn is_json_media_type(headers: &reqwest::header::HeaderMap) -> bool {
    base_media_type(headers)
        .is_some_and(|base| base == "application/json" || base.ends_with("+json"))
}

fn is_url_delim(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '}' | '>' | ',' | ';')
}

fn is_secret_delim(c: char) -> bool {
    c.is_whitespace() || matches!(c, '&' | '"' | '\'' | ')' | ']' | '}' | '>' | ',' | ';')
}

fn starts_with_ascii_ci(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn redact_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let rest = &input[i..];
        let matched = ["https://", "http://", "wss://", "ws://"]
            .into_iter()
            .find(|p| starts_with_ascii_ci(rest, p));
        if matched.is_some() {
            out.push_str("[URL]");
            let skip = rest
                .char_indices()
                .find(|&(_, c)| is_url_delim(c))
                .map(|(idx, _)| idx)
                .unwrap_or(rest.len());
            i += skip;
        } else {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn redact_bearer_and_kv_secrets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let mut prev_ident = false;
    const KV_KEYS: [&str; 9] = [
        "access_token=",
        "api_key=",
        "apikey=",
        "token=",
        "secret=",
        "password=",
        "passwd=",
        "auth=",
        "key=",
    ];
    while i < input.len() {
        let rest = &input[i..];
        if !prev_ident && starts_with_ascii_ci(rest, "bearer ") {
            let after_prefix = &rest[7..];
            let ws_len = after_prefix
                .char_indices()
                .find(|&(_, c)| !c.is_whitespace())
                .map(|(idx, _)| idx)
                .unwrap_or(after_prefix.len());
            let tok_part = &after_prefix[ws_len..];
            let tok_len = tok_part
                .char_indices()
                .find(|&(_, c)| is_secret_delim(c))
                .map(|(idx, _)| idx)
                .unwrap_or(tok_part.len());
            if tok_len > 0 {
                out.push_str("Bearer [REDACTED]");
                i += 7 + ws_len + tok_len;
                prev_ident = false;
                continue;
            }
        }
        if !prev_ident {
            if let Some(key) = KV_KEYS.into_iter().find(|k| starts_with_ascii_ci(rest, k)) {
                out.push_str(&rest[..key.len()]);
                out.push_str("[REDACTED]");
                let val_part = &rest[key.len()..];
                let val_len = val_part
                    .char_indices()
                    .find(|&(_, c)| is_secret_delim(c))
                    .map(|(idx, _)| idx)
                    .unwrap_or(val_part.len());
                i += key.len() + val_len;
                prev_ident = false;
                continue;
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        prev_ident = ch.is_ascii_alphanumeric() || ch == '_';
        i += ch.len_utf8();
    }
    out
}

/// Sanitize an upstream error message (`music-svc/v1` §8):
/// strip control characters, redact configured token + embedded URLs + Bearer
/// and credential key-value pairs, and truncate to `<= 200` characters.
pub(super) fn sanitize_error_message(raw: &str, configured_token: Option<&str>) -> Option<String> {
    let mut cleaned = String::with_capacity(raw.len());
    let mut last_space = true;
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t') || ch.is_whitespace() {
            if !last_space {
                cleaned.push(' ');
                last_space = true;
            }
        } else if !ch.is_control() {
            cleaned.push(ch);
            last_space = false;
        }
    }
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return None;
    }
    let redacted = if let Some(tok) = configured_token.map(str::trim).filter(|t| !t.is_empty()) {
        cleaned.replace(tok, "[REDACTED]")
    } else {
        cleaned.to_string()
    };
    let redacted = redact_urls(&redacted);
    let redacted = redact_bearer_and_kv_secrets(&redacted);
    let truncated: String = redacted
        .trim()
        .chars()
        .take(MAX_ERROR_MESSAGE_CHARS)
        .collect();
    if truncated.is_empty() {
        None
    } else {
        Some(truncated)
    }
}

/// Parse a non-`2xx` `music-svc/v1` response body defensively (`<= 8 KiB`,
/// JSON/`*+json` only, `{error:{...}}` envelope + flat fallback, canonical code
/// mapping with non-retryable clamp). Falls back cleanly to `MusicError::Http`.
pub(super) async fn parse_online_error(
    resp: reqwest::Response,
    configured_token: Option<&str>,
) -> MusicError {
    if resp.status().is_redirection() || !is_json_media_type(resp.headers()) {
        return MusicError::Http;
    }
    let Ok(bytes) = read_bounded(resp, MAX_ERROR_BODY).await else {
        return MusicError::Http;
    };
    if bytes.is_empty() {
        return MusicError::Http;
    }
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return MusicError::Http;
    };
    let Some(obj) = val
        .get("error")
        .and_then(Value::as_object)
        .or_else(|| val.as_object())
    else {
        return MusicError::Http;
    };
    let Some(code) = obj.get("code").and_then(Value::as_str) else {
        return MusicError::Http;
    };
    let detail = obj
        .get("message")
        .and_then(Value::as_str)
        .and_then(|m| sanitize_error_message(m, configured_token));
    let wire_retryable = obj.get("retryable").and_then(Value::as_bool);
    match code.trim().to_ascii_uppercase().as_str() {
        "VIP_REQUIRED" => MusicError::VipRequired { detail },
        "GEO_BLOCKED" => MusicError::GeoBlocked { detail },
        "NOT_FOUND" => MusicError::NotFound { detail },
        "RATE_LIMITED" => MusicError::RateLimited {
            detail,
            retryable: wire_retryable.unwrap_or(true),
        },
        "UNSUPPORTED_FORMAT" => MusicError::UnsupportedFormat { detail },
        "UNAUTHORIZED" => MusicError::Unauthorized { detail },
        "UPSTREAM_ERROR" => MusicError::UpstreamError {
            detail,
            retryable: wire_retryable.unwrap_or(true),
        },
        _ => MusicError::Http,
    }
}

pub(super) async fn library_search(
    client: &reqwest::Client,
    conn: &MusicConnection,
    secret: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<Track>, MusicError> {
    let q = query.trim();
    if q.chars().count() > 80 || q.chars().any(char::is_control) {
        return Err(MusicError::Response);
    }
    let resp = if q.is_empty() {
        let url = subsonic_url(
            conn,
            secret,
            "getRandomSongs",
            &[("size", limit.to_string())],
        )?;
        client
            .get(url)
            .send()
            .await
            .map_err(|_| MusicError::Connection)?
    } else {
        let url = subsonic_url(
            conn,
            secret,
            "search3",
            &[
                ("query", q.to_string()),
                ("songCount", limit.to_string()),
                ("artistCount", "0".into()),
                ("albumCount", "0".into()),
            ],
        )?;
        client
            .get(url)
            .send()
            .await
            .map_err(|_| MusicError::Connection)?
    };
    if !resp.status().is_success() {
        return Err(MusicError::Http);
    }
    let body = body_limited(resp).await?;
    let root = &body["subsonic-response"];
    if root["status"] != "ok" {
        // Auth/permission errors land here (error code in the body, never the
        // secret) — the caller reports "library rejected the request".
        return Err(MusicError::Rejected);
    }
    let rows = &root[if q.is_empty() {
        "randomSongs"
    } else {
        "searchResult3"
    }]["song"];
    let bind = binding(conn);
    let mut out = Vec::new();
    if let Some(items) = rows.as_array() {
        for row in items.iter().take(limit) {
            let id = row["id"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| row["id"].as_u64().map(|v| v.to_string()))
                .unwrap_or_default();
            if !valid_library_id(&id) {
                continue;
            }
            let title: String = row["title"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(256)
                .collect();
            if title.trim().is_empty() {
                continue;
            }
            let artist: String = row["artist"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(256)
                .collect();
            out.push(Track {
                source: Source::Library,
                id,
                title,
                artist,
                binding: bind.clone(),
            });
        }
    }
    Ok(out)
}

// --- music-svc/v1 (online) ------------------------------------------------

pub(super) async fn online_search(
    client: &reqwest::Client,
    conn: &MusicConnection,
    token: Option<&str>,
    query: &str,
    limit: usize,
) -> Result<Vec<Track>, MusicError> {
    let q = query.trim();
    if q.is_empty() {
        // The online service is query-driven: there is nothing to browse.
        return Err(MusicError::Response);
    }
    let base = conn.endpoint.trim_end_matches('/');
    let url = format!("{base}/v1/search?q={}&limit={}", urlencoding(q), limit);
    let mut req = client.get(url);
    if let Some(tok) = token.map(str::trim).filter(|t| !t.is_empty()) {
        req = req.bearer_auth(tok);
    }
    let resp = req.send().await.map_err(|_| MusicError::Connection)?;
    if !resp.status().is_success() {
        return Err(parse_online_error(resp, token).await);
    }
    let body = body_limited(resp).await?;
    let bind = binding(conn);
    let mut out = Vec::new();
    if let Some(items) = body["results"].as_array() {
        for row in items.iter().take(limit) {
            let id = row["id"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| row["id"].as_u64().map(|v| v.to_string()))
                .unwrap_or_default();
            if !valid_online_id(&id) {
                continue;
            }
            let title: String = row["title"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(256)
                .collect();
            if title.trim().is_empty() {
                continue;
            }
            let artist: String = row["artist"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(256)
                .collect();
            out.push(Track {
                source: Source::Online,
                id,
                title,
                artist,
                binding: bind.clone(),
            });
        }
    }
    Ok(out)
}

pub(super) async fn open_stream(
    client: &reqwest::Client,
    public_client: &reqwest::Client,
    allow_loopback: bool,
    core_http_port: u16,
    cfg: &MusicConfig,
    secrets: &Secrets,
    track: &Track,
) -> Result<reqwest::Response, MusicError> {
    match track.source {
        Source::Library => {
            let conn = cfg.library.as_ref().ok_or(MusicError::SourceDisabled)?;
            let secret = secrets.library.as_ref().ok_or(MusicError::Credential)?;
            if track.binding != binding(conn) {
                return Err(MusicError::CandidateRequired);
            }
            let url = subsonic_url(
                conn,
                secret,
                "stream",
                &[("id", track.id.clone()), ("format", "raw".into())],
            )?;
            let resp = client
                .get(url)
                .send()
                .await
                .map_err(|_| MusicError::Connection)?;
            if !resp.status().is_success() {
                return Err(MusicError::Http);
            }
            validate_stream_content_type(resp.headers())?;
            Ok(resp)
        }
        Source::Online => {
            let conn = cfg.online.as_ref().ok_or(MusicError::SourceDisabled)?;
            if track.binding != binding(conn) {
                return Err(MusicError::CandidateRequired);
            }
            if !valid_online_id(&track.id) {
                return Err(MusicError::Response);
            }
            let base = conn.endpoint.trim_end_matches('/');
            // 192 kbps: the device plays mono PCM, so a bigger bitrate buys
            // nothing a listener can hear.
            let url = format!(
                "{base}/v1/stream/{}?max_br=192",
                encode_path_segment(&track.id)
            );
            let token = secrets
                .online
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty());
            let auth_headers = token
                .map(|tok| vec![(reqwest::header::AUTHORIZATION, format!("Bearer {tok}"))])
                .unwrap_or_default();
            let opts = GuardedStreamOptions {
                initial_url: &url,
                initial_policy: OutboundPolicy::Lan {
                    reject_public_ip_literals: false,
                    allow_loopback,
                },
                allow_loopback,
                core_http_port,
                max_hops: ONLINE_STREAM_MAX_HOPS,
                auth_headers,
                extra_headers: Vec::new(),
            };
            let resp = match open_guarded_stream(client, public_client, &opts).await {
                Ok(r) => r,
                Err(GuardedStreamError::Transport(_)) => return Err(MusicError::Connection),
                Err(GuardedStreamError::HttpStatus(resp)) => {
                    return Err(parse_online_error(*resp, token).await);
                }
                Err(
                    GuardedStreamError::InvalidUrl(_)
                    | GuardedStreamError::MissingRedirectLocation
                    | GuardedStreamError::TooManyRedirects { .. },
                ) => return Err(MusicError::Http),
            };
            validate_stream_content_type(resp.headers())?;
            Ok(resp)
        }
        Source::Story | Source::Radio | Source::Dlna | Source::Sendspin => {
            Err(MusicError::SourceDisabled)
        }
    }
}

// --- music-svc/v1 health & bounded stream probe (§4 & §9) ------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AudioSniff {
    Empty,
    Mp3,
    Flac,
    Wav,
    M4a,
    Adts,
    OggUnsupported,
    NonAudio(&'static str),
    Unknown,
}

impl AudioSniff {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            AudioSniff::Empty => "empty",
            AudioSniff::Mp3 => "mp3",
            AudioSniff::Flac => "flac",
            AudioSniff::Wav => "wav",
            AudioSniff::M4a => "m4a",
            AudioSniff::Adts => "adts",
            AudioSniff::OggUnsupported => "ogg",
            AudioSniff::NonAudio(_) => "non_audio",
            AudioSniff::Unknown => "unknown",
        }
    }
}

fn is_mpeg_audio_frame_header(hdr: &[u8]) -> bool {
    if hdr.len() < 4 || hdr[0] != 0xFF || (hdr[1] & 0xE0) != 0xE0 {
        return false;
    }
    let version = (hdr[1] >> 3) & 0x03;
    let layer = (hdr[1] >> 1) & 0x03;
    let bitrate_idx = (hdr[2] >> 4) & 0x0F;
    let sample_rate_idx = (hdr[2] >> 2) & 0x03;
    // Reject reserved MPEG version (01), reserved layer (00 -> belongs to ADTS),
    // bad bitrate (1111), and reserved sample rate (11).
    version != 1 && layer != 0 && bitrate_idx != 0x0F && sample_rate_idx != 0x03
}

fn is_adts_frame_header(hdr: &[u8]) -> bool {
    if hdr.len() < 7 || hdr[0] != 0xFF || (hdr[1] & 0xF6) != 0xF0 {
        return false;
    }
    let sample_rate_idx = (hdr[2] >> 2) & 0x0F;
    let frame_len = (((hdr[3] & 0x03) as usize) << 11)
        | ((hdr[4] as usize) << 3)
        | (((hdr[5] >> 5) & 0x07) as usize);
    sample_rate_idx <= 12 && frame_len >= 7
}

fn decode_utf8_prefix(bytes: &[u8]) -> Option<&str> {
    match std::str::from_utf8(bytes) {
        Ok(s) => Some(s),
        Err(e) => {
            // A bounded 4096-byte prefix may slice a multi-byte UTF-8 char at
            // the end (`error_len() == None`); accept the valid prefix before it.
            if e.error_len().is_none() && e.valid_up_to() > 0 {
                std::str::from_utf8(&bytes[..e.valid_up_to()]).ok()
            } else {
                None
            }
        }
    }
}

/// Sniff audio container / frame magic bytes on a bounded `<= 4096`-byte stream
/// prefix (`music-svc/v1` §9).
///
/// Policy:
/// - Known native containers (`ID3` / MPEG sync, `fLaC`, `RIFF..WAVE`, ISO BMFF
///   `ftyp`, ADTS) pass cleanly.
/// - `OggS` is flagged explicitly as `OggUnsupported` (since `hm-core` does not
///   compile `ogg`/`vorbis` decoders).
/// - Empty bodies and plaintext/HTML/XML/HLS/JSON payloads are rejected even
///   when `Content-Type` was `application/octet-stream` or omitted.
/// - Unrecognized non-text binary bytes return `Unknown` (surfaced as a warning
///   rather than a hard failure to avoid false negatives on raw streams with
///   unusual preambles).
pub(super) fn sniff_audio_prefix(bytes: &[u8]) -> AudioSniff {
    if bytes.is_empty() {
        return AudioSniff::Empty;
    }
    if bytes.starts_with(b"ID3") {
        return AudioSniff::Mp3;
    }
    if bytes.starts_with(b"fLaC") {
        return AudioSniff::Flac;
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return AudioSniff::Wav;
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return AudioSniff::M4a;
    }
    if bytes.starts_with(b"OggS") {
        return AudioSniff::OggUnsupported;
    }

    // Check raw MPEG audio / ADTS frame sync (allowing up to 32 leading zero
    // padding bytes that some raw streams emit).
    let pad = bytes.iter().take(32).take_while(|&&b| b == 0).count();
    let sync_slice = &bytes[pad..];
    if is_mpeg_audio_frame_header(sync_slice) {
        return AudioSniff::Mp3;
    }
    if is_adts_frame_header(sync_slice) {
        return AudioSniff::Adts;
    }

    // Reject obvious non-audio text/markup/playlist/JSON payloads even if the
    // server returned `application/octet-stream` or omitted `Content-Type`.
    let no_bom = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let trimmed_bytes = match no_bom.iter().position(|b| !b.is_ascii_whitespace()) {
        Some(idx) => &no_bom[idx..],
        None => return AudioSniff::NonAudio("text"),
    };
    if let Ok(head) = std::str::from_utf8(&trimmed_bytes[..trimmed_bytes.len().min(16)]) {
        if starts_with_ascii_ci(head, "<!doctype")
            || starts_with_ascii_ci(head, "<html")
            || starts_with_ascii_ci(head, "<head")
            || starts_with_ascii_ci(head, "<body")
            || starts_with_ascii_ci(head, "<?xml")
        {
            return AudioSniff::NonAudio("html_or_xml");
        }
        if starts_with_ascii_ci(head, "#extm3u") {
            return AudioSniff::NonAudio("hls_playlist");
        }
    }
    if !no_bom.contains(&0) {
        if let Some(text) = decode_utf8_prefix(no_bom) {
            let trimmed = text.trim_start();
            if (trimmed.starts_with('{') && trimmed.contains(':')) || trimmed.starts_with("[{") {
                return AudioSniff::NonAudio("json");
            }
            if !trimmed.is_empty()
                && text
                    .chars()
                    .all(|c| !c.is_control() || matches!(c, '\r' | '\n' | '\t'))
            {
                return AudioSniff::NonAudio("text");
            }
        }
    }

    AudioSniff::Unknown
}

fn parse_health_json(bytes: &[u8]) -> Result<(), MusicError> {
    let val: Value = serde_json::from_slice(bytes).map_err(|_| MusicError::Response)?;
    let status_ok = val
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("ok"));
    let legacy_ok = val.get("ok").and_then(Value::as_bool) == Some(true);
    if status_ok || legacy_ok {
        Ok(())
    } else {
        Err(MusicError::Response)
    }
}

async fn send_health_get(
    client: &reqwest::Client,
    allow_loopback: bool,
    core_http_port: u16,
    url: &str,
    token: Option<&str>,
) -> Result<reqwest::Response, MusicError> {
    let parsed = validate_outbound_url(
        url,
        OutboundPolicy::Lan {
            reject_public_ip_literals: false,
            allow_loopback,
        },
    )
    .map_err(|_| MusicError::Http)?;
    reject_self_core_loopback(&parsed, core_http_port).map_err(|_| MusicError::Http)?;
    let mut req = client.get(url);
    if let Some(tok) = token.map(str::trim).filter(|t| !t.is_empty()) {
        req = req.bearer_auth(tok);
    }
    req.send().await.map_err(|_| MusicError::Connection)
}

/// Step 1 of `music-svc/v1` probe (§4): `GET /health` with `404`-only fallback
/// to `GET /v1/health`. Rejects `3xx` and non-`2xx` (parsing structured errors),
/// and fails fast without calling `/v1/health` on any non-`404` failure.
pub(super) async fn online_health_probe(
    client: &reqwest::Client,
    allow_loopback: bool,
    core_http_port: u16,
    conn: &MusicConnection,
    token: Option<&str>,
) -> Result<&'static str, MusicError> {
    let base = conn.endpoint.trim_end_matches('/');
    let primary_url = format!("{base}/health");
    let fut = async {
        let resp =
            send_health_get(client, allow_loopback, core_http_port, &primary_url, token).await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            drop(resp);
            let fallback_url = format!("{base}/v1/health");
            let resp =
                send_health_get(client, allow_loopback, core_http_port, &fallback_url, token)
                    .await?;
            if !resp.status().is_success() {
                return Err(parse_online_error(resp, token).await);
            }
            let bytes = read_bounded(resp, MAX_ERROR_BODY)
                .await
                .map_err(|_| MusicError::Response)?;
            parse_health_json(&bytes)?;
            return Ok("/v1/health");
        }
        if !resp.status().is_success() {
            return Err(parse_online_error(resp, token).await);
        }
        let bytes = read_bounded(resp, MAX_ERROR_BODY)
            .await
            .map_err(|_| MusicError::Response)?;
        parse_health_json(&bytes)?;
        Ok("/health")
    };
    tokio::time::timeout(HEALTH_PROBE_TIMEOUT, fut)
        .await
        .map_err(|_| MusicError::Connection)?
}

pub(super) struct StreamProbeResult {
    pub http_status: u16,
    pub media_type: Option<String>,
    pub bytes_read: usize,
    pub sniff: AudioSniff,
    pub warning: Option<String>,
}

/// Step 3 of `music-svc/v1` probe (§9): bounded `Range: bytes=0-4095` stream
/// probe reusing PR 2's `open_guarded_stream`, MIME rejection, and structured
/// error parsing, capped at `<= 4096` bytes via `read_prefix` and `<= 6 s`
/// end-to-end timeout.
pub(super) async fn online_stream_probe(
    stream_client: &reqwest::Client,
    public_stream_client: &reqwest::Client,
    allow_loopback: bool,
    core_http_port: u16,
    conn: &MusicConnection,
    token: Option<&str>,
    track: &Track,
) -> Result<StreamProbeResult, (MusicError, Option<String>)> {
    if !valid_online_id(&track.id) {
        return Err((MusicError::Response, None));
    }
    let base = conn.endpoint.trim_end_matches('/');
    let url = format!(
        "{base}/v1/stream/{}?max_br=192",
        encode_path_segment(&track.id)
    );
    let trimmed_tok = token.map(str::trim).filter(|t| !t.is_empty());
    let auth_headers = trimmed_tok
        .map(|tok| vec![(reqwest::header::AUTHORIZATION, format!("Bearer {tok}"))])
        .unwrap_or_default();
    let opts = GuardedStreamOptions {
        initial_url: &url,
        initial_policy: OutboundPolicy::Lan {
            reject_public_ip_literals: false,
            allow_loopback,
        },
        allow_loopback,
        core_http_port,
        max_hops: ONLINE_STREAM_MAX_HOPS,
        auth_headers,
        extra_headers: vec![(reqwest::header::RANGE, "bytes=0-4095".into())],
    };

    let fut = async {
        let resp = match open_guarded_stream(stream_client, public_stream_client, &opts).await {
            Ok(r) => r,
            Err(GuardedStreamError::Transport(_)) => return Err((MusicError::Connection, None)),
            Err(GuardedStreamError::HttpStatus(resp)) => {
                return Err((parse_online_error(*resp, trimmed_tok).await, None));
            }
            Err(
                GuardedStreamError::InvalidUrl(_)
                | GuardedStreamError::MissingRedirectLocation
                | GuardedStreamError::TooManyRedirects { .. },
            ) => return Err((MusicError::Http, None)),
        };
        let http_status = resp.status().as_u16();
        validate_stream_content_type(resp.headers()).map_err(|e| (e, None))?;
        let media_type = base_media_type(resp.headers()).map(|m| sanitize_media_type(&m));
        let prefix = read_prefix(resp, STREAM_PROBE_BYTES)
            .await
            .map_err(|_| (MusicError::Connection, None))?;
        let bytes_read = prefix.len();
        let sniff = sniff_audio_prefix(&prefix);
        match sniff {
            AudioSniff::Empty => Err((
                MusicError::StreamInvalid {
                    media_type: "empty".into(),
                },
                Some("音频流返回空内容（0 字节）".into()),
            )),
            AudioSniff::NonAudio(kind) => Err((
                MusicError::StreamInvalid {
                    media_type: kind.into(),
                },
                Some(format!("音频流返回了非音频内容（{kind}）")),
            )),
            AudioSniff::OggUnsupported => Ok(StreamProbeResult {
                http_status,
                media_type,
                bytes_read,
                sniff,
                warning: Some(
                    "检测到 Ogg 音频流，但当前核心未启用 Ogg/Vorbis 解码器，建议服务端输出 mp3/flac/wav/m4a".into(),
                ),
            }),
            AudioSniff::Unknown => Ok(StreamProbeResult {
                http_status,
                media_type,
                bytes_read,
                sniff,
                warning: Some("未识别到常见音频文件头，播放时可能无法解码".into()),
            }),
            AudioSniff::Mp3
            | AudioSniff::Flac
            | AudioSniff::Wav
            | AudioSniff::M4a
            | AudioSniff::Adts => Ok(StreamProbeResult {
                http_status,
                media_type,
                bytes_read,
                sniff,
                warning: None,
            }),
        }
    };

    tokio::time::timeout(STREAM_PROBE_TIMEOUT, fut)
        .await
        .map_err(|_| (MusicError::Connection, Some("取流探测超时（>6s）".into())))?
}
