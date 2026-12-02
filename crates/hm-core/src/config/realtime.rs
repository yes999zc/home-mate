//! Full-duplex Speech-to-Speech (S2S) Realtime Voice configuration.
//!
//! Everyday household voice interaction stays half-duplex (`hm-core` cascaded
//! ASR → LLM → TTS). When the user explicitly enters full-duplex chat mode,
//! `hm-core` connects to the configured S2S provider as the conversational
//! front-end ("mouth & ears") while keeping `hm-core` as the sole cerebellum
//! executor for home control, reminders, music, and Master Brain delegation.
//!
//! Supported providers:
//! - `volc` (Doubao Realtime Voice 3.0 / Seeduplex, `wss://openspeech.bytedance.com/api/v3/duplex/realtime/dialogue`)
//! - `local` (self-hosted local S2S bridge speaking the same Seeduplex-style event dialect with a tool bridge)
//!
//! Secrets live exclusively in the encrypted Vault (`realtime.api_key`), never
//! in `config` or `config_history`. When `provider == Volc` and no dedicated
//! `realtime.api_key` is stored, `ConfigService::realtime_api_key` falls back
//! to `tts.api_key` / `VOLC_API_KEY`.

use super::ConfigError;
use serde::{Deserialize, Serialize};

pub const REALTIME_KEY: &str = "realtime";
pub const REALTIME_API_KEY_SECRET: &str = "realtime.api_key";

pub const DEFAULT_VOLC_REALTIME_URL: &str =
    "wss://openspeech.bytedance.com/api/v3/duplex/realtime/dialogue";
pub const DEFAULT_VOLC_REALTIME_MODEL: &str = "1.2.6.1";
pub const DEFAULT_VOLC_REALTIME_VOICE: &str = "zh_female_xiaohe_jupiter_bigtts";
pub const DEFAULT_REALTIME_IDLE_TIMEOUT_SECS: u64 = 120;
pub const MIN_REALTIME_IDLE_TIMEOUT_SECS: u64 = 30;
pub const MAX_REALTIME_IDLE_TIMEOUT_SECS: u64 = 1_800;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RealtimeProviderKind {
    #[default]
    Volc,
    Local,
}

impl RealtimeProviderKind {
    /// Self-hosted providers: plain `ws://` on the LAN is fine and no cloud key is needed.
    pub fn is_local(self) -> bool {
        matches!(self, Self::Local)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Volc => "volc",
            Self::Local => "local",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RealtimeConfig {
    /// Master opt-in switch. Everyday default is `false` (half-duplex only).
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub provider: RealtimeProviderKind,
    /// Optional WebSocket endpoint override. Empty uses provider default for `volc`.
    #[serde(default)]
    pub endpoint: String,
    /// Optional model identifier override (default `"1.2.6.1"` for `volc`).
    #[serde(default)]
    pub model: String,
    /// Optional voice id override (default `"zh_female_xiaohe_jupiter_bigtts"` for `volc`).
    #[serde(default)]
    pub voice: String,
    /// Automatic hangup back to half-duplex after this many idle seconds.
    #[serde(default = "default_idle_timeout_secs")]
    pub idle_timeout_secs: u64,
    /// Optional persona/system instructions override. Empty uses Home Mate default.
    #[serde(default)]
    pub instructions: String,
    /// Environment variable fallback when no stored secret exists.
    #[serde(default = "default_api_key_env")]
    pub api_key_env: String,
}

fn default_idle_timeout_secs() -> u64 {
    DEFAULT_REALTIME_IDLE_TIMEOUT_SECS
}

fn default_api_key_env() -> String {
    "VOLC_API_KEY".into()
}

impl Default for RealtimeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: RealtimeProviderKind::Volc,
            endpoint: String::new(),
            model: String::new(),
            voice: String::new(),
            idle_timeout_secs: DEFAULT_REALTIME_IDLE_TIMEOUT_SECS,
            instructions: String::new(),
            api_key_env: default_api_key_env(),
        }
    }
}

impl RealtimeConfig {
    pub fn normalized(mut self) -> Self {
        self.endpoint = self.endpoint.trim().to_string();
        self.model = self.model.trim().to_string();
        self.voice = self.voice.trim().to_string();
        self.instructions = self.instructions.trim().to_string();
        self.api_key_env = self.api_key_env.trim().to_string();
        self.idle_timeout_secs = self.idle_timeout_secs.clamp(
            MIN_REALTIME_IDLE_TIMEOUT_SECS,
            MAX_REALTIME_IDLE_TIMEOUT_SECS,
        );
        self
    }

    pub fn effective_endpoint(&self) -> String {
        if !self.endpoint.is_empty() {
            return self.endpoint.clone();
        }
        match self.provider {
            RealtimeProviderKind::Volc => DEFAULT_VOLC_REALTIME_URL.to_string(),
            RealtimeProviderKind::Local => String::new(),
        }
    }

    pub fn effective_model(&self) -> String {
        if !self.model.is_empty() {
            return self.model.clone();
        }
        match self.provider {
            RealtimeProviderKind::Volc => DEFAULT_VOLC_REALTIME_MODEL.to_string(),
            RealtimeProviderKind::Local => "local-s2s".to_string(),
        }
    }

    pub fn effective_voice(&self) -> String {
        if !self.voice.is_empty() {
            return self.voice.clone();
        }
        match self.provider {
            RealtimeProviderKind::Volc => DEFAULT_VOLC_REALTIME_VOICE.to_string(),
            RealtimeProviderKind::Local => "default".to_string(),
        }
    }

    pub fn validate(&self, allow_loopback: bool) -> Result<(), ConfigError> {
        let ep = self.effective_endpoint();
        if self.enabled && ep.is_empty() {
            return Err(ConfigError::PersonalEndpoint(
                "realtime.endpoint is required when local provider is enabled".into(),
            ));
        }
        if !ep.is_empty() {
            let parsed = reqwest::Url::parse(&ep).map_err(|_| {
                ConfigError::PersonalEndpoint(
                    "realtime.endpoint must be a valid ws:// or wss:// URL".into(),
                )
            })?;
            match parsed.scheme() {
                "wss" => {}
                "ws" if self.provider.is_local() => {}
                "ws" if allow_loopback => {}
                _ => {
                    return Err(ConfigError::PersonalEndpoint(
                        "realtime.endpoint must use wss:// (ws:// is allowed for local provider)"
                            .into(),
                    ));
                }
            }
            let host_str = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
            if host_str.is_empty() {
                return Err(ConfigError::PersonalEndpoint(
                    "realtime.endpoint missing host".into(),
                ));
            }
            let bare_host = host_str
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim_end_matches('.');
            if bare_host == "metadata.google.internal" {
                return Err(ConfigError::PersonalEndpoint(
                    "realtime.endpoint cannot target cloud metadata hosts".into(),
                ));
            }
            if !allow_loopback && (bare_host == "localhost" || bare_host.ends_with(".localhost")) {
                return Err(ConfigError::PersonalEndpoint(
                    "realtime.endpoint cannot target loopback in production".into(),
                ));
            }
            if let Ok(ip) = bare_host.parse::<std::net::IpAddr>() {
                let v4_opt = match ip {
                    std::net::IpAddr::V4(v4) => Some(v4),
                    std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped(),
                };
                if let Some(v4) = v4_opt {
                    if v4.is_link_local() || v4.is_unspecified() {
                        return Err(ConfigError::PersonalEndpoint(
                            "realtime.endpoint cannot target link-local or unspecified hosts"
                                .into(),
                        ));
                    }
                    if !allow_loopback && v4.is_loopback() {
                        return Err(ConfigError::PersonalEndpoint(
                            "realtime.endpoint cannot target loopback in production".into(),
                        ));
                    }
                } else if let std::net::IpAddr::V6(v6) = ip {
                    let seg0 = v6.segments()[0];
                    if (seg0 & 0xffc0) == 0xfe80 || v6.is_unspecified() {
                        return Err(ConfigError::PersonalEndpoint(
                            "realtime.endpoint cannot target link-local or unspecified hosts"
                                .into(),
                        ));
                    }
                    if !allow_loopback && v6.is_loopback() {
                        return Err(ConfigError::PersonalEndpoint(
                            "realtime.endpoint cannot target loopback in production".into(),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn is_ready(&self) -> bool {
        self.enabled && !self.effective_endpoint().is_empty()
    }

    pub fn is_ready_with_key(&self, has_key: bool) -> bool {
        self.is_ready() && (self.provider.is_local() || has_key)
    }

    pub fn state_word(&self, has_key: bool) -> &'static str {
        if self.is_ready_with_key(has_key) {
            "ready"
        } else if self.enabled && matches!(self.provider, RealtimeProviderKind::Volc) && !has_key {
            "missing_key"
        } else if !self.endpoint.is_empty() || self.enabled {
            "disabled"
        } else {
            "unconfigured"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn realtime_config_defaults_and_validation() {
        let def = RealtimeConfig::default();
        assert!(!def.enabled);
        assert_eq!(def.provider, RealtimeProviderKind::Volc);
        assert_eq!(def.effective_endpoint(), DEFAULT_VOLC_REALTIME_URL);
        assert_eq!(def.effective_model(), DEFAULT_VOLC_REALTIME_MODEL);
        assert_eq!(def.effective_voice(), DEFAULT_VOLC_REALTIME_VOICE);
        assert_eq!(def.idle_timeout_secs, DEFAULT_REALTIME_IDLE_TIMEOUT_SECS);
        assert!(def.validate(false).is_ok());

        let local_ok = RealtimeConfig {
            enabled: true,
            provider: RealtimeProviderKind::Local,
            endpoint: "ws://192.168.1.10:8950/v1/realtime".into(),
            idle_timeout_secs: 5,
            ..Default::default()
        }
        .normalized();
        assert_eq!(local_ok.idle_timeout_secs, MIN_REALTIME_IDLE_TIMEOUT_SECS);
        assert!(local_ok.validate(false).is_ok());

        let bad_meta = RealtimeConfig {
            enabled: true,
            provider: RealtimeProviderKind::Local,
            endpoint: "ws://169.254.169.254/v1/realtime".into(),
            ..Default::default()
        };
        assert!(bad_meta.validate(false).is_err());

        let bad_volc_ws = RealtimeConfig {
            enabled: true,
            provider: RealtimeProviderKind::Volc,
            endpoint: "ws://openspeech.bytedance.com/api/v3/duplex/realtime/dialogue".into(),
            ..Default::default()
        };
        assert!(bad_volc_ws.validate(false).is_err());

        let local_missing = RealtimeConfig {
            enabled: true,
            provider: RealtimeProviderKind::Local,
            endpoint: String::new(),
            ..Default::default()
        };
        assert!(local_missing.validate(false).is_err());
    }

    fn local_cfg(endpoint: &str) -> RealtimeConfig {
        RealtimeConfig {
            enabled: true,
            provider: RealtimeProviderKind::Local,
            endpoint: endpoint.into(),
            ..Default::default()
        }
    }

    #[test]
    fn realtime_endpoint_rejects_loopback_linklocal_unspecified_and_metadata_forms() {
        for ep in [
            "ws://169.254.169.254/x",
            "ws://169.254.10.20/x",
            "ws://0.0.0.0:8950/x",
            "ws://[::]:8950/x",
            "ws://[::ffff:169.254.169.254]/x",
            "ws://[fe80::1]/x",
            "ws://metadata.google.internal/x",
            "ws://metadata.google.internal./x",
        ] {
            assert!(
                local_cfg(ep).validate(false).is_err(),
                "{ep} must be rejected even with loopback disallowed"
            );
            assert!(
                local_cfg(ep).validate(true).is_err(),
                "{ep} must be rejected even when loopback is allowed"
            );
        }
        for ep in [
            "ws://127.0.0.1:8950/x",
            "ws://127.0.0.2:8950/x",
            "ws://[::1]:8950/x",
            "ws://[::ffff:127.0.0.1]/x",
            "ws://localhost:8950/x",
            "ws://localhost.:8950/x",
            "ws://foo.localhost:8950/x",
        ] {
            assert!(
                local_cfg(ep).validate(false).is_err(),
                "{ep} must be rejected in production"
            );
            assert!(
                local_cfg(ep).validate(true).is_ok(),
                "{ep} is allowed only when loopback is explicitly allowed (tests)"
            );
        }
        assert!(local_cfg("ws://192.168.1.10:8950/x")
            .validate(false)
            .is_ok());
        assert!(local_cfg("wss://s2s.example.com/x").validate(false).is_ok());
    }

    #[test]
    fn realtime_state_word_tracks_key_readiness() {
        let volc = RealtimeConfig {
            enabled: true,
            ..Default::default()
        };
        assert_eq!(volc.state_word(false), "missing_key");
        assert!(!volc.is_ready_with_key(false));
        assert_eq!(volc.state_word(true), "ready");
        assert!(volc.is_ready_with_key(true));
        let local = local_cfg("ws://192.168.1.10:8950/x");
        assert_eq!(local.state_word(false), "ready");
        assert!(local.is_ready_with_key(false));
        assert_eq!(RealtimeConfig::default().state_word(false), "unconfigured");
    }
}
