//! Configuration for the built-in Sendspin v1 audio receiver (`open-cast-rx`).
//!
//! Default is `enabled: false` (opt-in from the management API / console).
//! When enabled, `hm-core` connects (client-initiated) to a user-configured
//! LAN Sendspin server (such as Music Assistant `2.11.1+`) over encrypted
//! `Noise_KKpsk2` WebSocket and feeds decoded `pcm_s16le` directly into
//! `MusicRuntime`'s shared gateway `media` pipeline — zero HTTP loopback and
//! zero double decoding.
//!
//! Secrets (`sendspin.psk`, plus node-local `sendspin.keypair`) never live in
//! the JSON config row; they are stored sealed in SQLite's `secrets` table.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use super::default_true;

pub const SENDSPIN_KEY: &str = "sendspin";
/// Optional write-only pre-shared pairing key / token stored in `secrets`.
pub const SENDSPIN_PSK_SECRET: &str = "sendspin.psk";
/// Node-local Curve25519 static private key (`32` raw bytes, base64url) stored
/// in `secrets`. Deliberately excluded from `CONFIG_SECRETS` so household
/// backups / fleet pushes never clone one speaker's `client_id` onto another.
pub const SENDSPIN_KEYPAIR_SECRET: &str = "sendspin.keypair";

pub const MAX_SENDSPIN_NAME_BYTES: usize = 64;
pub const MAX_SENDSPIN_TARGET_CHARS: usize = 64;
pub const MAX_SENDSPIN_OUTPUT_DELAY_MS: u32 = 5_000;
pub const MAX_SENDSPIN_PSK_CHARS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendspinConfig {
    /// Whether the Sendspin v1 client receiver is active. Disabled by default.
    #[serde(default)]
    pub enabled: bool,
    /// Explicit Sendspin server WebSocket URL (e.g. `ws://192.168.1.168:8927/sendspin`).
    #[serde(default)]
    pub server_url: String,
    /// Optional friendly name advertised in Sendspin `client/hello` (`<= 64` UTF-8 bytes).
    /// Empty falls back to the core's assistant name + device label.
    #[serde(default)]
    pub friendly_name: String,
    /// Optional target gateway `stable_id` (Phase 1 single-target direct connect;
    /// empty auto-selects the sole online `audio_out` gateway on per-unit cores).
    #[serde(default)]
    pub target_device: String,
    /// Whether unpaired Sentinel-keyed playback is permitted on this LAN link.
    #[serde(default = "default_true")]
    pub unpaired_access: bool,
    /// Output delay hint in milliseconds reported in `client/state` (`0..=5000`).
    #[serde(default)]
    pub output_delay_ms: u32,
}

impl Default for SendspinConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            server_url: String::new(),
            friendly_name: String::new(),
            target_device: String::new(),
            unpaired_access: true,
            output_delay_ms: 0,
        }
    }
}

/// Read-back shape for `GET /api/v0/config/sendspin`: secrets are never returned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendspinStatus {
    pub enabled: bool,
    pub server_url: String,
    pub server_host: String,
    pub friendly_name: String,
    pub target_device: String,
    pub unpaired_access: bool,
    pub output_delay_ms: u32,
    pub psk_set: bool,
    pub revision: String,
}

/// Canonical `(scheme, lowercase_host, effective_port)` origin for detecting
/// endpoint changes that must clear any previously bound `sendspin.psk`.
pub fn server_url_origin(raw: &str) -> Option<(String, String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let url = reqwest::Url::parse(trimmed).ok()?;
    let scheme = url.scheme().to_ascii_lowercase();
    let host = url.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    let port = url.port_or_known_default()?;
    Some((scheme, host, port))
}

/// Return a redacted host-only summary (`host:port`, stripping path/query/userinfo)
/// safe for diagnostics and runtime status readback.
pub fn redacted_server_host(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Ok(url) = reqwest::Url::parse(trimmed) else {
        return String::new();
    };
    let Some(host) = url.host_str() else {
        return String::new();
    };
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// Validate a Sendspin WebSocket URL against LAN SSRF policy + self-core loopback port guard.
///
/// Enforces:
/// - Scheme strictly `ws` or `wss` (no `http`, `file`, etc.)
/// - No embedded userinfo (`user:pass@`), query, fragment, whitespace, or control chars
/// - `OutboundPolicy::Lan { reject_public_ip_literals: true, allow_loopback }` (rejects
///   link-local `169.254.0.0/16` / `fe80::/10`, cloud metadata, multicast, unspecified,
///   public IP literals, and loopback unless `allow_loopback` is enabled for tests)
/// - Always blocks `hm-core`'s own HTTP bind port on loopback hosts.
pub fn validate_sendspin_url(
    raw: &str,
    allow_loopback: bool,
    core_http_port: u16,
) -> Result<reqwest::Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("server_url must not be empty".into());
    }
    if trimmed.len() > 2048 || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("server_url is too long or contains control/whitespace characters".into());
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|_| "server_url is malformed".to_string())?;
    let http_equiv_scheme = match parsed.scheme() {
        "ws" => "http",
        "wss" => "https",
        _ => return Err("server_url scheme must be ws or wss".into()),
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("server_url must not contain userinfo".into());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("server_url must not contain query or fragment".into());
    }
    if parsed.host_str().is_none() {
        return Err("server_url is missing a host".into());
    }

    // Reuse hm-core's canonical LAN outbound URL validator on the http(s) equivalent.
    let mut http_equiv = parsed.clone();
    http_equiv
        .set_scheme(http_equiv_scheme)
        .map_err(|()| "server_url scheme normalization failed".to_string())?;
    crate::tool::http::validate_outbound_url(
        http_equiv.as_str(),
        crate::tool::http::OutboundPolicy::Lan {
            reject_public_ip_literals: true,
            allow_loopback,
        },
    )
    .map_err(|e| e.to_string())?;

    reject_self_core_loopback(&parsed, core_http_port)?;
    Ok(parsed)
}

fn reject_self_core_loopback(url: &reqwest::Url, core_http_port: u16) -> Result<(), String> {
    if core_http_port == 0 {
        return Ok(());
    }
    let port = url.port_or_known_default().unwrap_or(80);
    if port != core_http_port {
        return Ok(());
    }
    let host = url
        .host_str()
        .unwrap_or("")
        .trim_matches(['[', ']'])
        .trim_end_matches('.');
    let host_lower = host.to_ascii_lowercase();
    let is_loopback_host = host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host.parse::<IpAddr>().is_ok_and(crate::net::is_loopback_ip);
    if is_loopback_host {
        return Err("server_url must not target hm-core's own loopback port".into());
    }
    Ok(())
}

impl SendspinConfig {
    pub(crate) fn normalized_with(
        mut self,
        allow_loopback: bool,
        core_http_port: u16,
    ) -> Result<Self, super::ConfigError> {
        self.server_url = self.server_url.trim().to_owned();
        self.friendly_name = self.friendly_name.trim().to_owned();
        self.target_device = self.target_device.trim().to_owned();

        if self.friendly_name.len() > MAX_SENDSPIN_NAME_BYTES
            || self.friendly_name.chars().any(char::is_control)
        {
            return Err(super::ConfigError::BadSendspin(
                "friendly_name must be at most 64 UTF-8 bytes without control characters".into(),
            ));
        }
        if self.target_device.chars().count() > MAX_SENDSPIN_TARGET_CHARS
            || self.target_device.chars().any(char::is_control)
        {
            return Err(super::ConfigError::BadSendspin(
                "target_device must be at most 64 characters without control characters".into(),
            ));
        }
        if self.output_delay_ms > MAX_SENDSPIN_OUTPUT_DELAY_MS {
            return Err(super::ConfigError::BadSendspin(format!(
                "output_delay_ms must be 0..={MAX_SENDSPIN_OUTPUT_DELAY_MS}"
            )));
        }

        if self.server_url.is_empty() {
            if self.enabled {
                return Err(super::ConfigError::BadSendspin(
                    "server_url is required when sendspin is enabled".into(),
                ));
            }
        } else {
            let parsed = validate_sendspin_url(&self.server_url, allow_loopback, core_http_port)
                .map_err(super::ConfigError::BadSendspin)?;
            self.server_url = parsed.to_string();
        }
        Ok(self)
    }
}
