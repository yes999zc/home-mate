//! Configuration for the built-in UPnP / DLNA Digital Media Renderer (DMR).
//!
//! Default is `enabled: false` (opt-in from the management API / console).
//! When enabled, `hm-core` exposes each online gateway as a standard UPnP
//! `MediaRenderer:1` on the local LAN so Music Assistant (DLNA Player Provider)
//! and DLNA casting apps can push audio through Home Mate's existing `media`
//! channel without fighting the voice gateway for ALSA or breaking wake ducking.

use serde::{Deserialize, Serialize};

pub const DLNA_KEY: &str = "dlna";
pub(crate) const MAX_DLNA_PREFIX_CHARS: usize = 40;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DlnaConfig {
    /// Whether the UPnP/DLNA renderer endpoints and SSDP discovery responder are active.
    #[serde(default)]
    pub enabled: bool,
    /// Optional friendly-name prefix shown in Music Assistant / DLNA apps.
    /// Empty uses the core's configured assistant name (e.g. "Home Mate").
    #[serde(default)]
    pub name_prefix: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DlnaStatus {
    pub enabled: bool,
    pub name_prefix: String,
    pub revision: String,
}

impl DlnaConfig {
    pub(crate) fn normalized(mut self) -> Result<Self, super::ConfigError> {
        self.name_prefix = self.name_prefix.trim().to_owned();
        if self.name_prefix.chars().count() > MAX_DLNA_PREFIX_CHARS
            || self.name_prefix.chars().any(|c| c.is_control())
        {
            return Err(super::ConfigError::BadDlnaPrefix);
        }
        Ok(self)
    }
}
