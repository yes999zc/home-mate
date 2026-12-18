//! General web information search (M2.5, multi-provider).
//!
//! Supports mainstream search providers behind one normalized `web.search`
//! contract: DeepSeek (default), SearXNG (self-hosted LAN/public, optional key),
//! Brave Search, Tavily, Bocha (博查), and Serper (Google).
//!
//! An unconfigured household must answer without sending one request. The key
//! is NOT in this block: it lives in the secrets table, so a status read can
//! only say whether one is set.

use super::{valid_news_endpoint, valid_public_endpoint, ConfigError};
use serde::{Deserialize, Serialize};

/// M2.5: general web information search. Its own block: a household may pick
/// a supported provider and point it at a compatible endpoint, and an
/// unconfigured household must answer without one request.
pub const SEARCH_KEY: &str = "search";
/// M2.5: the search API key (secrets table, write-only, `api_key_set`
/// read-back only). Stored and cleared here — never read from another service.
pub const SEARCH_SECRET: &str = "search.api_key";

// --- general web search (M2.5) --------------------------------------------

/// The provider accepts 1–50; the assistant READS at most `MAX_SEARCH_RESULTS`
/// of them (a spoken answer cannot carry fifty sources, and every extra row is
/// an instruction-shaped string in the prompt).
pub const MAX_SEARCH_COUNT: u8 = 50;
pub const MAX_SEARCH_RESULTS: usize = 8;
pub const DEFAULT_SEARCH_COUNT: u8 = 6;
pub const DEFAULT_SEARCH_TIMEOUT_MS: u64 = 8_000;

/// Supported general web search providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SearchProvider {
    #[default]
    Deepseek,
    Searxng,
    Brave,
    Tavily,
    Bocha,
    Serper,
}

impl SearchProvider {
    pub const ALL: &'static [Self] = &[
        Self::Deepseek,
        Self::Searxng,
        Self::Brave,
        Self::Tavily,
        Self::Bocha,
        Self::Serper,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deepseek => "deepseek",
            Self::Searxng => "searxng",
            Self::Brave => "brave",
            Self::Tavily => "tavily",
            Self::Bocha => "bocha",
            Self::Serper => "serper",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "deepseek" => Some(Self::Deepseek),
            "searxng" => Some(Self::Searxng),
            "brave" => Some(Self::Brave),
            "tavily" => Some(Self::Tavily),
            "bocha" => Some(Self::Bocha),
            "serper" => Some(Self::Serper),
            _ => None,
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::Deepseek => "https://api.deepseek.com/v1/tools/search",
            Self::Searxng => "",
            Self::Brave => "https://api.search.brave.com/res/v1/web/search",
            Self::Tavily => "https://api.tavily.com/search",
            Self::Bocha => "https://api.bochaai.com/v1/web-search",
            Self::Serper => "https://google.serper.dev/search",
        }
    }

    /// Cloud providers require an API key; self-hosted SearXNG does not
    /// (though an optional Bearer key is forwarded if stored).
    pub fn requires_api_key(self) -> bool {
        !matches!(self, Self::Searxng)
    }

    /// Self-hosted SearXNG typically lives on a household LAN/NAS (`PublicOrLan`);
    /// cloud search providers stay strictly on `Public` outbound policy.
    pub fn allows_lan(self) -> bool {
        matches!(self, Self::Searxng)
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Deepseek => "DeepSeek",
            Self::Searxng => "SearXNG",
            Self::Brave => "Brave Search",
            Self::Tavily => "Tavily",
            Self::Bocha => "博查 (Bocha)",
            Self::Serper => "Serper (Google)",
        }
    }
}

pub fn default_search_base_url() -> String {
    SearchProvider::Deepseek.default_base_url().into()
}

fn default_search_count() -> u8 {
    DEFAULT_SEARCH_COUNT
}

fn default_search_timeout_ms() -> u64 {
    DEFAULT_SEARCH_TIMEOUT_MS
}

/// Web information search. `api_key` is NOT here: it lives in the secrets
/// table, so a status read can only say whether one is set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub provider: SearchProvider,
    #[serde(default = "default_search_base_url")]
    pub base_url: String,
    /// How many results to ask the provider for (1–50). The model receives at
    /// most `MAX_SEARCH_RESULTS`.
    #[serde(default = "default_search_count")]
    pub count: u8,
    #[serde(default = "default_search_timeout_ms")]
    pub timeout_ms: u64,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: SearchProvider::Deepseek,
            base_url: default_search_base_url(),
            count: DEFAULT_SEARCH_COUNT,
            timeout_ms: DEFAULT_SEARCH_TIMEOUT_MS,
        }
    }
}

impl SearchConfig {
    /// Same three words as weather/news/home. Cloud providers require a key;
    /// self-hosted SearXNG requires an explicit endpoint URL (key optional).
    /// Unconfigured always refuses before any HTTP.
    pub fn state_word(&self, key_set: bool) -> &'static str {
        if (self.provider.requires_api_key() && !key_set) || self.base_url.trim().is_empty() {
            "unconfigured"
        } else if !self.enabled {
            "disabled"
        } else {
            "ready"
        }
    }

    /// What to ask the provider for (already validated on save, clamped here
    /// so a hand-edited store cannot send `count: 0`).
    pub fn effective_count(&self) -> u8 {
        self.count.clamp(1, MAX_SEARCH_COUNT)
    }

    /// What the model may see.
    pub fn result_cap(&self) -> usize {
        (self.effective_count() as usize).min(MAX_SEARCH_RESULTS)
    }
}

/// Read-back shape: no key value, only whether one is stored.
#[derive(Debug, Clone, Serialize)]
pub struct SearchStatus {
    pub enabled: bool,
    pub provider: SearchProvider,
    pub base_url: String,
    pub count: u8,
    pub timeout_ms: u64,
    pub api_key_set: bool,
    pub state: String,
    pub revision: String,
}

impl SearchConfig {
    pub(crate) fn normalized(self, allow_loopback: bool) -> Result<Self, ConfigError> {
        let mut cfg = self;
        let bad = |m: String| ConfigError::BadSearch(m);
        cfg.base_url = cfg.base_url.trim().to_string();
        if cfg.base_url.is_empty() {
            let fallback = cfg.provider.default_base_url();
            if !fallback.is_empty() {
                cfg.base_url = fallback.to_string();
            }
        }
        if !cfg.base_url.is_empty() {
            if cfg.provider.allows_lan() {
                if !valid_news_endpoint(&cfg.base_url, allow_loopback)
                    || !crate::config_delivery::portable_service_url(&cfg.base_url)
                {
                    return Err(bad(
                        "SearXNG 地址必须是合法的局域网或公网 HTTP(S) 地址，凭据请用独立密钥字段"
                            .into(),
                    ));
                }
            } else if !valid_public_endpoint(&cfg.base_url, allow_loopback)
                || !crate::config_delivery::portable_service_url(&cfg.base_url)
            {
                return Err(bad(
                    "接口地址必须是合法的公网 HTTP(S) 地址，凭据请用独立密钥字段".into(),
                ));
            }
        }
        if cfg.count == 0 || cfg.count > MAX_SEARCH_COUNT {
            return Err(bad(format!("条数必须是 1–{MAX_SEARCH_COUNT}")));
        }
        cfg.timeout_ms = cfg.timeout_ms.clamp(500, 15_000);
        Ok(cfg)
    }
}
