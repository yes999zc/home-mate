//! OpenAI-compatible Multimodal Vision (VLM) service configuration.
//!
//! Secrets live exclusively in the encrypted Vault (`vision.api_key`), never
//! in `config_kv` or `config_history`.

use super::ConfigError;
use serde::{Deserialize, Serialize};

pub const VISION_KEY: &str = "vision";
pub const VISION_API_KEY_SECRET: &str = "vision.api_key";

pub const DEFAULT_VISION_TIMEOUT_SECS: u64 = 20;
pub const MIN_VISION_TIMEOUT_SECS: u64 = 2;
pub const MAX_VISION_TIMEOUT_SECS: u64 = 60;

fn default_timeout_secs() -> u64 {
    DEFAULT_VISION_TIMEOUT_SECS
}

fn default_thinking() -> String {
    "disabled".into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisionConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    /// Hybrid thinking/reasoning mode (DeepSeek/GLM): `"disabled"` sends
    /// `thinking: {"type": "disabled"}` (fast, avoids exhausting `max_tokens`
    /// in `reasoning_content`); `""` omits `thinking` (safe for strict OpenAI
    /// endpoints that reject unknown top-level fields).
    #[serde(default = "default_thinking")]
    pub thinking: String,
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: String::new(),
            model: String::new(),
            timeout_secs: DEFAULT_VISION_TIMEOUT_SECS,
            thinking: default_thinking(),
        }
    }
}

impl VisionConfig {
    pub fn normalized(mut self) -> Self {
        self.base_url = self.base_url.trim().trim_end_matches('/').to_string();
        self.model = self.model.trim().to_string();
        self.timeout_secs = self
            .timeout_secs
            .clamp(MIN_VISION_TIMEOUT_SECS, MAX_VISION_TIMEOUT_SECS);
        self.thinking = self.thinking.trim().to_ascii_lowercase();
        self
    }

    pub fn validate(&self, allow_loopback: bool) -> std::result::Result<(), ConfigError> {
        if self.base_url.len() > 2048 || self.base_url.chars().any(char::is_control) {
            return Err(ConfigError::BadVision(
                "vision.base_url contains control characters or exceeds 2048 characters".into(),
            ));
        }
        if !self.base_url.is_empty() {
            let url = crate::tool::http::validate_outbound_url(
                &self.base_url,
                crate::tool::http::OutboundPolicy::PublicOrLan { allow_loopback },
            )
            .map_err(|e| ConfigError::BadVision(format!("vision.base_url invalid: {e}")))?;
            if url.query().is_some() {
                return Err(ConfigError::BadVision(
                    "vision.base_url cannot include query parameters".into(),
                ));
            }
            if !crate::config_delivery::portable_service_url(&self.base_url) {
                return Err(ConfigError::BadVision(
                    "vision.base_url cannot embed credentials, auth query parameters or fragments"
                        .into(),
                ));
            }
        }
        if self.model.len() > 256 || self.model.chars().any(char::is_control) {
            return Err(ConfigError::BadVision(
                "vision.model contains control characters or exceeds 256 characters".into(),
            ));
        }
        if !matches!(self.thinking.as_str(), "" | "disabled" | "enabled") {
            return Err(ConfigError::BadVision(
                "vision.thinking must be '', 'disabled', or 'enabled'".into(),
            ));
        }
        if self.enabled {
            if self.base_url.trim().is_empty() {
                return Err(ConfigError::BadVision(
                    "vision.base_url is required when vision is enabled".into(),
                ));
            }
            if self.model.trim().is_empty() {
                return Err(ConfigError::BadVision(
                    "vision.model is required when vision is enabled".into(),
                ));
            }
        }
        Ok(())
    }

    pub fn is_ready(&self) -> bool {
        self.enabled && !self.base_url.trim().is_empty() && !self.model.trim().is_empty()
    }

    pub fn state_word(&self) -> &'static str {
        if self.is_ready() {
            "ready"
        } else if !self.enabled
            && (!self.base_url.trim().is_empty() || !self.model.trim().is_empty())
        {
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
    fn defaults_normalize_and_state_word() {
        let def = VisionConfig::default();
        assert!(!def.enabled);
        assert_eq!(def.timeout_secs, DEFAULT_VISION_TIMEOUT_SECS);
        assert_eq!(def.thinking, "disabled");
        assert!(!def.is_ready());
        assert_eq!(def.state_word(), "unconfigured");

        // Existing persisted JSON without `thinking` must default to `"disabled"`.
        let legacy: VisionConfig = serde_json::from_str(
            r#"{"enabled":true,"base_url":"https://api.deepseek.com","model":"deepseek-flash","timeout_secs":20}"#,
        )
        .unwrap();
        assert_eq!(legacy.thinking, "disabled");

        let norm = VisionConfig {
            enabled: false,
            base_url: "  https://api.openai.com/v1///  ".into(),
            model: "  gpt-4o-mini ".into(),
            timeout_secs: 999,
            thinking: "  DISABLED ".into(),
        }
        .normalized();
        assert_eq!(norm.base_url, "https://api.openai.com/v1");
        assert_eq!(norm.model, "gpt-4o-mini");
        assert_eq!(norm.timeout_secs, MAX_VISION_TIMEOUT_SECS);
        assert_eq!(norm.thinking, "disabled");
        assert_eq!(norm.state_word(), "disabled");

        let min_norm = VisionConfig {
            timeout_secs: 0,
            ..norm
        }
        .normalized();
        assert_eq!(min_norm.timeout_secs, MIN_VISION_TIMEOUT_SECS);
    }

    #[test]
    fn validation_enforces_ssrf_and_portability() {
        let ok_public = VisionConfig {
            enabled: true,
            base_url: "https://api.openai.com/v1".into(),
            model: "gpt-4o-mini".into(),
            timeout_secs: 20,
            thinking: String::new(),
        };
        assert!(ok_public.validate(false).is_ok());

        for valid_thinking in ["", "disabled", "enabled"] {
            let ok = VisionConfig {
                thinking: valid_thinking.into(),
                ..ok_public.clone()
            };
            assert!(ok.validate(false).is_ok(), "thinking={valid_thinking:?}");
        }
        for bad_thinking in ["low", "high", "off", "disabled\n"] {
            let bad = VisionConfig {
                thinking: bad_thinking.into(),
                ..ok_public.clone()
            };
            assert!(bad.validate(false).is_err(), "thinking={bad_thinking:?}");
        }

        let ok_lan = VisionConfig {
            enabled: true,
            base_url: "http://192.168.1.50:11434/v1".into(),
            model: "qwen2.5-vl".into(),
            timeout_secs: 20,
            thinking: "disabled".into(),
        };
        assert!(ok_lan.validate(false).is_ok());

        let ok_mdns = VisionConfig {
            enabled: true,
            base_url: "http://mac-studio.local:8080/v1".into(),
            model: "qwen2.5-vl".into(),
            timeout_secs: 20,
            thinking: "disabled".into(),
        };
        assert!(ok_mdns.validate(false).is_ok());

        for bad_url in [
            "http://127.0.0.1:8080/v1",
            "http://localhost:11434/v1",
            "http://169.254.169.254/latest/meta-data",
            "http://[fe80::1]:8080/v1",
            "http://[::127.0.0.1]:8080/v1",
            "http://[::169.254.169.254]/v1",
            "http://[64:ff9b::169.254.169.254]/v1",
            "http://[64:ff9b::127.0.0.1]/v1",
            "http://[64:ff9b:1::1]/v1",
            "http://metadata.google.internal/v1",
            "https://user:pass@api.openai.com/v1",
            "https://api.openai.com/v1#frag",
            "https://api.openai.com/v1?api_key=secret",
            "https://api.openai.com/v1?foo=bar",
            "https://api.openai.com/v1?",
        ] {
            let bad = VisionConfig {
                enabled: false,
                base_url: bad_url.into(),
                model: "m".into(),
                timeout_secs: 20,
                thinking: "disabled".into(),
            };
            assert!(
                bad.validate(false).is_err(),
                "expected {bad_url} to fail validation with allow_loopback=false"
            );
        }

        let ok_nat64_public = VisionConfig {
            enabled: true,
            base_url: "https://[64:ff9b::1.1.1.1]/v1".into(),
            model: "gpt-4o-mini".into(),
            timeout_secs: 20,
            thinking: "disabled".into(),
        };
        assert!(ok_nat64_public.validate(false).is_ok());

        // Loopback allowed only when allow_loopback=true; metadata still blocked.
        let loopback = VisionConfig {
            enabled: true,
            base_url: "http://127.0.0.1:11434/v1".into(),
            model: "qwen2.5-vl".into(),
            timeout_secs: 20,
            thinking: "disabled".into(),
        };
        assert!(loopback.validate(true).is_ok());

        let loopback_v6 = VisionConfig {
            enabled: true,
            base_url: "http://[::1]:11434/v1".into(),
            model: "qwen2.5-vl".into(),
            timeout_secs: 20,
            thinking: "disabled".into(),
        };
        assert!(loopback_v6.validate(true).is_ok());

        let metadata = VisionConfig {
            enabled: true,
            base_url: "http://169.254.169.254/v1".into(),
            model: "qwen2.5-vl".into(),
            timeout_secs: 20,
            thinking: "disabled".into(),
        };
        assert!(metadata.validate(true).is_err());
    }
}
