//! Per-unit acoustic profile and night LED / orientation configuration,
//! keyed by `stable_id`.
//!
//! Per `AGENTS.md`: hardware is one Dot2 model and firmware family, not
//! interchangeable acoustics. Volume cap, mix levels, and VAD thresholds are
//! measured per unit and are NEVER copied across units during fleet push or
//! config import.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::{append_history, ConfigError, ConfigService};
use crate::store::Result;

pub const UNIT_ACOUSTIC_PROFILES_KEY: &str = "unit_acoustic_profiles";
pub const DEVICE_LED_CONFIGS_KEY: &str = "device_led_configs";
pub const DEVICE_AUDIO_EQS_KEY: &str = super::audio::DEVICE_AUDIO_EQS_KEY;

fn default_volume_cap() -> f64 {
    1.0
}

fn default_mix_gain() -> f32 {
    1.0
}

fn default_vad_threshold() -> f32 {
    0.5
}

fn default_night_start_minute() -> u16 {
    1320 // 22:00
}

fn default_night_end_minute() -> u16 {
    420 // 07:00
}

fn default_night_brightness_pct() -> u8 {
    10
}

/// Per-unit acoustic calibration parameters. Measured per physical unit and
/// never copied across units by fleet push or household backup import.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UnitAcousticProfile {
    #[serde(default = "default_volume_cap")]
    pub volume_cap: f64,
    #[serde(default = "default_mix_gain")]
    pub mix_gain: f32,
    #[serde(default = "default_vad_threshold")]
    pub vad_threshold: f32,
    /// Canonical Gateway capture onset threshold in dBFS (`-120.0..=0.0`).
    /// When absent, runtime falls back to the node's calibrated `vad.start_db`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onset_threshold_dbfs: Option<f32>,
    /// G2 media-only duck depth in dB. `None` = fully backward compatible:
    /// the delivery layer omits the key from `ConfigBlock::Acoustics` (the
    /// gateway keeps its persisted value) unless the slice-default kicks in.
    /// When present, must be finite with `-60.0 <= db < 0.0` (a 0 dB duck is
    /// a no-op; above 0 would boost media — mirroring the gateway's
    /// `validate_acoustics` bounds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_duck_db: Option<f32>,
    /// Per-unit microphone gain calibration offset (dB) applied to `rms_dbfs`
    /// during multi-speaker wake arbitration. Defaults to `0.0`.
    #[serde(default)]
    pub mic_gain_offset_db: f32,
    /// Whether `mic_gain_offset_db` has been field-calibrated for this unit.
    /// Defaults to `false` until measured and explicitly marked calibrated.
    #[serde(default)]
    pub mic_calibrated: bool,
}

impl Default for UnitAcousticProfile {
    fn default() -> Self {
        Self {
            volume_cap: default_volume_cap(),
            mix_gain: default_mix_gain(),
            vad_threshold: default_vad_threshold(),
            onset_threshold_dbfs: None,
            media_duck_db: None,
            mic_gain_offset_db: 0.0,
            mic_calibrated: false,
        }
    }
}

impl UnitAcousticProfile {
    pub fn validate(&self) -> std::result::Result<(), ConfigError> {
        if !self.volume_cap.is_finite() || !(0.0..=1.0).contains(&self.volume_cap) {
            return Err(ConfigError::BadDeviceProfile(format!(
                "volume_cap must be in 0.0..=1.0, got {}",
                self.volume_cap
            )));
        }
        if !self.mix_gain.is_finite() || !(0.05..=2.0).contains(&self.mix_gain) {
            return Err(ConfigError::BadDeviceProfile(format!(
                "mix_gain must be in 0.05..=2.0, got {}",
                self.mix_gain
            )));
        }
        if !self.vad_threshold.is_finite() || !(0.05..=0.99).contains(&self.vad_threshold) {
            return Err(ConfigError::BadDeviceProfile(format!(
                "vad_threshold must be in 0.05..=0.99, got {}",
                self.vad_threshold
            )));
        }
        if let Some(onset) = self.onset_threshold_dbfs {
            if !onset.is_finite() || !(-120.0..=0.0).contains(&onset) {
                return Err(ConfigError::BadDeviceProfile(format!(
                    "onset_threshold_dbfs must be in -120.0..=0.0, got {onset}"
                )));
            }
        }
        if let Some(db) = self.media_duck_db {
            if !db.is_finite() || !(-60.0..0.0).contains(&db) {
                return Err(ConfigError::BadDeviceProfile(format!(
                    "media_duck_db must be in -60.0..<0.0, got {db}"
                )));
            }
        }
        if !self.mic_gain_offset_db.is_finite()
            || !(-24.0..=24.0).contains(&self.mic_gain_offset_db)
        {
            return Err(ConfigError::BadDeviceProfile(format!(
                "mic_gain_offset_db must be in -24.0..=24.0, got {}",
                self.mic_gain_offset_db
            )));
        }
        Ok(())
    }
}

/// Per-unit night-mode LED dimming schedule and physical ring orientation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DeviceLedConfig {
    #[serde(default)]
    pub night_enabled: bool,
    #[serde(default = "default_night_start_minute")]
    pub night_start_minute: u16,
    #[serde(default = "default_night_end_minute")]
    pub night_end_minute: u16,
    #[serde(default = "default_night_brightness_pct")]
    pub night_brightness_pct: u8,
    #[serde(default)]
    pub orientation_rotation: u8,
    #[serde(default)]
    pub orientation_reverse: bool,
}

impl Default for DeviceLedConfig {
    fn default() -> Self {
        Self {
            night_enabled: false,
            night_start_minute: default_night_start_minute(),
            night_end_minute: default_night_end_minute(),
            night_brightness_pct: default_night_brightness_pct(),
            orientation_rotation: 0,
            orientation_reverse: false,
        }
    }
}

impl DeviceLedConfig {
    pub fn validate(&self) -> std::result::Result<(), ConfigError> {
        if self.night_start_minute >= 1440 {
            return Err(ConfigError::BadDeviceProfile(format!(
                "night_start_minute must be 0..1440, got {}",
                self.night_start_minute
            )));
        }
        if self.night_end_minute >= 1440 {
            return Err(ConfigError::BadDeviceProfile(format!(
                "night_end_minute must be 0..1440, got {}",
                self.night_end_minute
            )));
        }
        if self.night_brightness_pct > 100 {
            return Err(ConfigError::BadDeviceProfile(format!(
                "night_brightness_pct must be 0..=100, got {}",
                self.night_brightness_pct
            )));
        }
        if self.orientation_rotation >= 12 {
            return Err(ConfigError::BadDeviceProfile(format!(
                "orientation_rotation must be 0..12 LED steps, got {}",
                self.orientation_rotation
            )));
        }
        Ok(())
    }
}

fn validate_device_id(device: &str) -> std::result::Result<&str, ConfigError> {
    let device = device.trim();
    if device.is_empty() || device.chars().count() > 64 || device.chars().any(char::is_control) {
        return Err(ConfigError::BadDeviceProfile(
            "device id must be 1–64 visible characters".into(),
        ));
    }
    Ok(device)
}

impl ConfigService {
    /// All per-unit acoustic profiles keyed by `stable_id`.
    pub fn unit_acoustic_profiles(&self) -> Result<BTreeMap<String, UnitAcousticProfile>> {
        match self.store.config_get(UNIT_ACOUSTIC_PROFILES_KEY)? {
            Some(raw) => Ok(serde_json::from_str(&raw)?),
            None => Ok(Default::default()),
        }
    }

    /// Acoustic profile for a single `stable_id` (or defaults if not yet customized).
    pub fn unit_acoustic_profile(&self, device: &str) -> Result<UnitAcousticProfile> {
        let all = self.unit_acoustic_profiles()?;
        Ok(all.get(device.trim()).cloned().unwrap_or_default())
    }

    /// Save one unit's acoustic profile.
    pub fn save_unit_acoustic_profile(
        &self,
        device: &str,
        profile: UnitAcousticProfile,
        actor: &str,
    ) -> std::result::Result<UnitAcousticProfile, ConfigError> {
        let device = validate_device_id(device)?;
        profile.validate()?;
        let mut all = self.unit_acoustic_profiles()?;
        all.insert(device.to_string(), profile.clone());
        self.store
            .config_set(UNIT_ACOUSTIC_PROFILES_KEY, &serde_json::to_string(&all)?)?;
        append_history(
            &self.store,
            actor,
            "device_profile",
            &format!(
                "{device}: volume_cap={:.2} mix_gain={:.2} vad_threshold={:.2}",
                profile.volume_cap, profile.mix_gain, profile.vad_threshold
            ),
            &serde_json::json!({
                "device": device,
                "acoustic": profile,
            }),
        )?;
        Ok(profile)
    }

    /// All per-unit LED configs keyed by `stable_id`.
    pub fn device_led_configs(&self) -> Result<BTreeMap<String, DeviceLedConfig>> {
        match self.store.config_get(DEVICE_LED_CONFIGS_KEY)? {
            Some(raw) => Ok(serde_json::from_str(&raw)?),
            None => Ok(Default::default()),
        }
    }

    /// LED config for a single `stable_id` (or defaults if not yet customized).
    pub fn device_led_config(&self, device: &str) -> Result<DeviceLedConfig> {
        let all = self.device_led_configs()?;
        Ok(all.get(device.trim()).cloned().unwrap_or_default())
    }

    /// Save one unit's LED config.
    pub fn save_device_led_config(
        &self,
        device: &str,
        cfg: DeviceLedConfig,
        actor: &str,
    ) -> std::result::Result<DeviceLedConfig, ConfigError> {
        let device = validate_device_id(device)?;
        cfg.validate()?;
        let mut all = self.device_led_configs()?;
        all.insert(device.to_string(), cfg.clone());
        self.store
            .config_set(DEVICE_LED_CONFIGS_KEY, &serde_json::to_string(&all)?)?;
        append_history(
            &self.store,
            actor,
            "device_led",
            &format!(
                "{device}: night={} ({}..{}, {}%) rot={} rev={}",
                cfg.night_enabled,
                cfg.night_start_minute,
                cfg.night_end_minute,
                cfg.night_brightness_pct,
                cfg.orientation_rotation,
                cfg.orientation_reverse
            ),
            &serde_json::json!({
                "device": device,
                "led": cfg,
            }),
        )?;
        Ok(cfg)
    }

    /// C2 slice 2: all per-device tone overrides keyed by `stable_id`.
    pub fn device_audio_eqs(&self) -> Result<BTreeMap<String, crate::config::AudioEqConfig>> {
        match self.store.config_get(DEVICE_AUDIO_EQS_KEY)? {
            Some(raw) => Ok(serde_json::from_str(&raw)?),
            None => Ok(Default::default()),
        }
    }

    /// This device's own tone override, when it has one. `None` means the
    /// device follows the household layer (the resolver then applies the
    /// class/profile default).
    pub fn device_audio_eq(&self, device: &str) -> Result<Option<crate::config::AudioEqConfig>> {
        let all = self.device_audio_eqs()?;
        Ok(all.get(device.trim()).cloned())
    }

    /// Save one device's tone override (history scope `device_audio`). The
    /// caller pushes it to the device; nothing here talks to the gateway.
    pub fn save_device_audio_eq(
        &self,
        device: &str,
        cfg: crate::config::AudioEqConfig,
        actor: &str,
    ) -> std::result::Result<crate::config::AudioEqConfig, ConfigError> {
        let device = validate_device_id(device)?;
        cfg.validate().map_err(ConfigError::BadAudioEq)?;
        let mut all = self.device_audio_eqs()?;
        all.insert(device.to_string(), cfg.clone());
        self.store
            .config_set(DEVICE_AUDIO_EQS_KEY, &serde_json::to_string(&all)?)?;
        append_history(
            &self.store,
            actor,
            "device_audio",
            &format!(
                "{device}: curve={} bands={}",
                cfg.curve,
                cfg.bands
                    .iter()
                    .map(|b| format!("{}Hz{:+.1}dB Q{:.2}", b.freq, b.gain_db, b.q))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            &serde_json::json!({
                "device": device,
                "audio_eq": cfg,
            }),
        )?;
        Ok(cfg)
    }

    /// Drop one device's tone override: the device follows the household
    /// default again (history scope `device_audio`).
    pub fn clear_device_audio_eq(
        &self,
        device: &str,
        actor: &str,
    ) -> std::result::Result<(), ConfigError> {
        let device = validate_device_id(device)?;
        let mut all = self.device_audio_eqs()?;
        if all.remove(device.trim()).is_none() {
            return Ok(());
        }
        self.store
            .config_set(DEVICE_AUDIO_EQS_KEY, &serde_json::to_string(&all)?)?;
        append_history(
            &self.store,
            actor,
            "device_audio",
            &format!("{device}: override cleared (follows household default)"),
            &serde_json::json!({
                "device": device,
                "audio_eq": serde_json::Value::Null,
            }),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod media_duck_tests {
    use super::*;

    fn profile_with_media_duck_db(db: Option<f32>) -> UnitAcousticProfile {
        UnitAcousticProfile {
            media_duck_db: db,
            ..Default::default()
        }
    }

    #[test]
    fn media_duck_db_absent_by_default_and_backward_compatible() {
        let p = UnitAcousticProfile::default();
        assert_eq!(p.media_duck_db, None);
        p.validate().expect("default profile must validate");

        // Older persisted rows without the key deserialize to None unchanged.
        let legacy: UnitAcousticProfile =
            serde_json::from_str(r#"{"volume_cap":0.8,"mix_gain":1.1,"vad_threshold":0.5}"#)
                .unwrap();
        assert_eq!(legacy.media_duck_db, None);
        legacy.validate().expect("legacy row must validate");
    }

    #[test]
    fn media_duck_db_accepts_the_measured_negative_range() {
        for db in [-60.0f32, -30.0, -12.0, -0.5] {
            let p = profile_with_media_duck_db(Some(db));
            p.validate()
                .unwrap_or_else(|e| panic!("{db} dB must be accepted: {e}"));
        }
        // Round-trips through the persisted map JSON.
        let p = profile_with_media_duck_db(Some(-12.0));
        let raw = serde_json::to_string(&p).unwrap();
        assert!(raw.contains("media_duck_db"), "{raw}");
        let back: UnitAcousticProfile = serde_json::from_str(&raw).unwrap();
        assert_eq!(back.media_duck_db, Some(-12.0));
    }

    #[test]
    fn media_duck_db_rejects_zero_positive_non_finite_and_deeper_than_minus_sixty() {
        for bad in [0.0f32, 3.5, -60.5, -120.0, f32::NAN, f32::INFINITY] {
            let p = profile_with_media_duck_db(Some(bad));
            let err = p
                .validate()
                .expect_err(&format!("{bad} dB must be rejected"));
            assert!(
                err.to_string().contains("media_duck_db"),
                "{bad}: wrong error {err}"
            );
        }
    }
}
