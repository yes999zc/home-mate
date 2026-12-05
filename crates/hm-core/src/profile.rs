//! Runtime hardware profile tuning (`HM_PROFILE`).
//!
//! Enables a single `hm-core` binary (such as the standalone Android Core companion APK)
//! to adapt its runtime footprint cleanly to constrained headless speakers like the
//! Phicomm R1 (512 MB RAM, 32-bit RK3229) vs generic Android devices vs default desktop/NAS.

use rusqlite::Connection;

/// Active runtime profile parsed from `HM_PROFILE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeProfile {
    /// Default desktop / NAS / Dot2 Linux profile (no extra RAM throttling).
    Default,
    /// Phicomm R1 (RK3229, 512 MB RAM, Android 5.1.1 32-bit): conservative SQLite
    /// page cache (1 MiB), disabled SQLite mmap, file temp_store, and 2 tokio workers.
    PhicommR1,
    /// Xiaomi AI Speaker Pro LX06 (256 MB RAM, tmpfs-backed logs/bundles):
    /// conservative SQLite page cache (1 MiB), disabled SQLite mmap, file
    /// temp_store, 2 tokio workers, passthrough EQ, and low-RAM journal caps.
    Lx06,
    /// Generic Android companion (phones, tablets, 86 wall panels): moderate SQLite
    /// page cache (2 MiB), disabled SQLite mmap, and 2 tokio workers.
    GenericAndroid,
    /// Explicit custom profile label passed via `HM_PROFILE` (reported in `/api/v0/status`).
    Custom(String),
}

impl RuntimeProfile {
    /// Parse a profile string (trimmed, case-insensitive).
    pub fn parse(raw: Option<&str>) -> Self {
        let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::Default;
        };
        match trimmed.to_ascii_lowercase().as_str() {
            "default" => Self::Default,
            "phicomm-r1" => Self::PhicommR1,
            "lx06" => Self::Lx06,
            "generic-android" => Self::GenericAndroid,
            other => Self::Custom(other.to_string()),
        }
    }

    /// Read the active profile from the `HM_PROFILE` environment variable.
    pub fn from_env() -> Self {
        let raw = std::env::var("HM_PROFILE").ok();
        Self::parse(raw.as_deref())
    }

    /// Canonical profile name exposed by `/api/v0/status`.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Default => "default",
            Self::PhicommR1 => "phicomm-r1",
            Self::Lx06 => "lx06",
            Self::GenericAndroid => "generic-android",
            Self::Custom(name) => name.as_str(),
        }
    }

    /// True when this profile represents an LX06 unit (`HM_PROFILE=lx06` or
    /// custom `lx06*` label such as `lx06_shared_dmix`).
    pub fn is_lx06(&self) -> bool {
        match self {
            Self::Lx06 => true,
            Self::Custom(name) => name.trim().to_ascii_lowercase().starts_with("lx06"),
            Self::Default | Self::PhicommR1 | Self::GenericAndroid => false,
        }
    }

    /// True for RAM-constrained headless speakers (Phicomm R1, LX06) where
    /// bounded tokio workers, conservative SQLite memory, and smaller voice
    /// event journal/export caps prevent OOM spikes.
    pub fn is_low_ram(&self) -> bool {
        matches!(self, Self::PhicommR1 | Self::Lx06) || self.is_lx06()
    }

    /// Bounded Tokio multi-thread worker count for low-RAM embedded hosts.
    pub fn tokio_worker_threads(&self) -> Option<usize> {
        if self.is_low_ram() || matches!(self, Self::GenericAndroid) {
            Some(2)
        } else {
            None
        }
    }

    /// Negative KiB value for SQLite `PRAGMA cache_size` (e.g. `-1024` = 1 MiB).
    pub fn sqlite_cache_size_kib(&self) -> Option<i64> {
        if self.is_low_ram() {
            Some(-1024)
        } else if matches!(self, Self::GenericAndroid) {
            Some(-2048)
        } else {
            None
        }
    }

    /// Byte limit for SQLite `PRAGMA mmap_size` (`0` disables mmap on low-RAM devices).
    pub fn sqlite_mmap_size_bytes(&self) -> Option<i64> {
        if self.is_low_ram() || matches!(self, Self::GenericAndroid) {
            Some(0)
        } else {
            None
        }
    }

    /// Optional SQLite `PRAGMA temp_store` mode (`FILE` avoids RAM spikes during sorts).
    pub fn sqlite_temp_store(&self) -> Option<&'static str> {
        if self.is_low_ram() {
            Some("FILE")
        } else {
            None
        }
    }

    /// Default household audio EQ config for this hardware profile when no
    /// explicit `audio_eq` setting has been persisted in SQLite.
    ///
    /// `phicomm-r1` defaults to `"off"` (original-sound passthrough) so software
    /// EQ curves voiced for small speakers (Echo Dot 2 / LX06) never degrade
    /// R1's Harman Infinity drivers + AK7755 hardware DSP + TPA3118D2 crossover.
    ///
    /// C2 slice 2 (owner decision 2026-12-04): an `lx06`-labelled profile
    /// (`HM_PROFILE=lx06`, or the device's own `lx06_shared_dmix` name
    /// forwarded verbatim) also defaults to `"off"` — the EchoMuse voicing was
    /// measured on Dot2-class drivers and is not copied onto the LX06 array.
    /// Dot2-class profiles (`default`) keep `echomuse`.
    pub fn default_audio_eq(&self) -> crate::config::AudioEqConfig {
        if matches!(self, Self::PhicommR1) || self.is_lx06() {
            crate::config::AudioEqConfig::passthrough()
        } else {
            crate::config::AudioEqConfig::default()
        }
    }

    /// Apply profile-specific SQLite PRAGMAs to `conn`.
    pub fn apply_sqlite_pragmas(&self, conn: &Connection) -> rusqlite::Result<()> {
        if let Some(cache_kib) = self.sqlite_cache_size_kib() {
            conn.pragma_update(None, "cache_size", cache_kib)?;
        }
        if let Some(mmap_bytes) = self.sqlite_mmap_size_bytes() {
            conn.pragma_update(None, "mmap_size", mmap_bytes)?;
        }
        if let Some(temp_store) = self.sqlite_temp_store() {
            conn.pragma_update(None, "temp_store", temp_store)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_and_custom_profiles() {
        assert_eq!(RuntimeProfile::parse(None), RuntimeProfile::Default);
        assert_eq!(RuntimeProfile::parse(Some("")), RuntimeProfile::Default);
        assert_eq!(
            RuntimeProfile::parse(Some("  Phicomm-R1 ")),
            RuntimeProfile::PhicommR1
        );
        assert_eq!(RuntimeProfile::PhicommR1.as_str(), "phicomm-r1");
        assert_eq!(RuntimeProfile::PhicommR1.tokio_worker_threads(), Some(2));
        assert_eq!(
            RuntimeProfile::parse(Some("generic-android")),
            RuntimeProfile::GenericAndroid
        );
        assert_eq!(
            RuntimeProfile::GenericAndroid.tokio_worker_threads(),
            Some(2)
        );
        assert_eq!(
            RuntimeProfile::parse(Some("nas-edge")),
            RuntimeProfile::Custom("nas-edge".into())
        );
        assert_eq!(RuntimeProfile::Default.tokio_worker_threads(), None);
    }

    #[test]
    fn phicomm_r1_applies_low_ram_sqlite_pragmas() {
        let conn = Connection::open_in_memory().expect("open in-memory sqlite");
        RuntimeProfile::PhicommR1
            .apply_sqlite_pragmas(&conn)
            .expect("apply phicomm-r1 pragmas");
        let cache_size: i64 = conn
            .pragma_query_value(None, "cache_size", |r| r.get(0))
            .expect("query cache_size");
        let temp_store: i64 = conn
            .pragma_query_value(None, "temp_store", |r| r.get(0))
            .expect("query temp_store");
        assert_eq!(cache_size, -1024);
        // SQLite temp_store=FILE maps to integer 1.
        assert_eq!(temp_store, 1);
    }

    #[test]
    fn store_open_with_profile_applies_pragmas_on_file_db() {
        let dir = std::env::temp_dir().join(format!(
            "hm-profile-test-{}-{}",
            std::process::id(),
            crate::id::now_ms()
        ));
        let db = dir.join("home-mate.db");
        let store =
            crate::store::Store::open_with_profile(&db, &RuntimeProfile::PhicommR1).expect("open");
        let (cache_size, mmap_size, temp_store): (i64, i64, i64) = store
            .with(|c| {
                let cs: i64 = c.pragma_query_value(None, "cache_size", |r| r.get(0))?;
                let ms: i64 = c.pragma_query_value(None, "mmap_size", |r| r.get(0))?;
                let ts: i64 = c.pragma_query_value(None, "temp_store", |r| r.get(0))?;
                Ok((cs, ms, ts))
            })
            .expect("query pragmas");
        assert_eq!(cache_size, -1024);
        assert_eq!(mmap_size, 0);
        assert_eq!(temp_store, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phicomm_r1_defaults_audio_eq_to_passthrough_while_default_keeps_echomuse() {
        let r1 = RuntimeProfile::PhicommR1.default_audio_eq();
        assert_eq!(r1.curve, "off");
        assert_eq!(r1.bands.len(), 3);
        assert!(r1.validate().is_ok());

        let def = RuntimeProfile::Default.default_audio_eq();
        assert_eq!(def.curve, "echomuse");
        assert!(def.validate().is_ok());

        let generic = RuntimeProfile::GenericAndroid.default_audio_eq();
        assert_eq!(generic.curve, "echomuse");
    }

    /// C2 slice 2 (owner decision 2026-12-04): an `lx06`-labelled profile —
    /// `HM_PROFILE=lx06` or the unit's own `lx06_shared_dmix` name — defaults
    /// to passthrough; Dot2-class profiles keep EchoMuse.
    #[test]
    fn lx06_labelled_profiles_default_audio_eq_to_passthrough() {
        let exact = RuntimeProfile::parse(Some("lx06"));
        assert_eq!(exact, RuntimeProfile::Lx06);
        assert!(exact.is_lx06());
        assert!(exact.is_low_ram());
        assert_eq!(exact.tokio_worker_threads(), Some(2));
        assert_eq!(exact.sqlite_cache_size_kib(), Some(-1024));
        assert_eq!(exact.sqlite_mmap_size_bytes(), Some(0));
        assert_eq!(exact.sqlite_temp_store(), Some("FILE"));
        assert_eq!(exact.default_audio_eq().curve, "off");

        for raw in ["lx06_shared_dmix", "LX06-Shared-Dmix"] {
            let p = RuntimeProfile::parse(Some(raw));
            assert!(matches!(p, RuntimeProfile::Custom(_)), "{raw}");
            assert!(p.is_lx06(), "{raw}");
            assert!(p.is_low_ram(), "{raw}");
            let eq = p.default_audio_eq();
            assert_eq!(eq.curve, "off", "{raw}");
            assert!(eq.validate().is_ok());
        }
        // The Dot2-class default profile still ships EchoMuse.
        assert_eq!(RuntimeProfile::Default.default_audio_eq().curve, "echomuse");
    }
}
