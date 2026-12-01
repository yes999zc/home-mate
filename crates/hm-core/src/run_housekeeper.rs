//! OTA-delivered emOS `/run` tmpfs housekeeper.
//!
//! On Echo Dot 2 (`emOS`), `/run` is a 4 MiB RAM tmpfs shared by:
//! - `/run/net.log.1` & `/run/net.log` (`busybox ntpd` holds an open `O_APPEND`
//!   descriptor to `/run/net.log.1` after `/init`'s single rotation, growing
//!   ~14.7 KiB/h unbounded until `/run` hits `ENOSPC`),
//! - `/run/hm-core.log` & `/run/hm-direct.log` (and legacy `.1` backups from
//!   older on-device supervisor scripts that OTA does not overwrite),
//! - `/run/hm-loop/*.pcm` (diagnostic probe tracks up to ~960 KiB).
//!
//! Because OTA updates replace the `hm-core` binary without rewriting
//! `/data/hm/hm-core-supervisor.sh` or `/data/local/bin/start_server.sh`,
//! housekeeping lives natively inside `hm-core` and is strictly gated to root
//! running on Linux `emOS` (`ID=emos` in `/etc/os-release`) with `/run`.
//!
//! Active log files are truncated **in place** (`O_WRONLY | O_TRUNC | O_NOFOLLOW`,
//! never `O_CREAT`, never `unlink`) so daemons holding `O_APPEND` descriptors
//! immediately release tmpfs pages and keep writing cleanly from offset 0.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Sweep cadence on emOS speakers.
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// Default grace period before removing un-armed `.pcm` probe tracks during
/// steady-state sweeps, avoiding any race with an in-flight diagnostic read
/// right after `arm` is removed.
pub const DEFAULT_PROBE_STALE_AFTER: Duration = Duration::from_secs(30);

/// Snapshot of filesystem capacity and available space (from `statvfs(2)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FsSpace {
    pub total_bytes: u64,
    pub avail_bytes: u64,
}

impl FsSpace {
    /// Percentage of total space currently used (`0..=100`).
    pub fn used_pct(&self) -> u8 {
        if self.total_bytes == 0 {
            return 0;
        }
        let used = self.total_bytes.saturating_sub(self.avail_bytes);
        (used.saturating_mul(100) / self.total_bytes).min(100) as u8
    }
}

/// Configurable policy for one `/run` housekeeping sweep (injectable in tests).
#[derive(Debug, Clone)]
pub struct HousekeeperPolicy {
    pub run_dir: PathBuf,
    pub loop_dir: PathBuf,
    /// Enter emergency mode if `used_pct >= emergency_used_pct`.
    pub emergency_used_pct: u8,
    /// Enter emergency mode if `avail_bytes < emergency_free_bytes`.
    pub emergency_free_bytes: u64,
    /// Active log files truncated in place: `(name, normal_cap, emergency_cap)`.
    /// Never unlinked (open `O_APPEND` descriptors stay attached to the inode).
    pub capped_logs: Vec<(&'static str, u64, u64)>,
    /// Legacy rotated `.1` backup files that no daemon keeps open: `(name, max_normal_bytes)`.
    /// Removed if larger than `max_normal_bytes` or unconditionally in emergency mode.
    pub stale_backups: Vec<(&'static str, u64)>,
    /// Minimum age of un-armed `.pcm` files in `loop_dir` before steady-state removal.
    pub probe_stale_after: Duration,
}

impl HousekeeperPolicy {
    /// Production policy for Echo Dot 2 `emOS` (4 MiB `/run` tmpfs).
    pub fn default_emos() -> Self {
        let loop_dir = std::env::var("HM_LOOP_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/run/hm-loop"));
        Self {
            run_dir: PathBuf::from("/run"),
            loop_dir,
            emergency_used_pct: 80,
            emergency_free_bytes: 768 * 1024,
            capped_logs: vec![
                // ntpd keeps an open O_APPEND FD on net.log.1 after /init rotates once.
                ("net.log.1", 128 * 1024, 0),
                ("net.log", 128 * 1024, 0),
                ("hm-core.log", 384 * 1024, 0),
                ("hm-direct.log", 384 * 1024, 0),
            ],
            stale_backups: vec![
                ("hm-core.log.1", 128 * 1024),
                ("hm-direct.log.1", 128 * 1024),
            ],
            probe_stale_after: DEFAULT_PROBE_STALE_AFTER,
        }
    }
}

/// Summary of actions taken during one housekeeping pass.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SweepReport {
    pub emergency: bool,
    pub truncated_files: Vec<String>,
    pub removed_files: Vec<String>,
    pub reclaimed_bytes: u64,
}

impl SweepReport {
    pub fn did_work(&self) -> bool {
        !self.truncated_files.is_empty() || !self.removed_files.is_empty()
    }
}

/// Returns `true` if `/etc/os-release` content identifies `emOS` (`ID=emos`).
pub fn is_emos_os_release(content: &str) -> bool {
    content.lines().any(|line| {
        let Some(raw) = line.trim().strip_prefix("ID=") else {
            return false;
        };
        let val = raw
            .trim()
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| {
                raw.trim()
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
            })
            .unwrap_or_else(|| raw.trim());
        val.eq_ignore_ascii_case("emos")
    })
}

/// Query filesystem capacity and available space via `libc::statvfs` (zero subprocesses).
#[cfg(unix)]
pub fn statvfs_space(path: &Path) -> Option<FsSpace> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut st) };
    if rc != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)]
    let frsize = if st.f_frsize > 0 {
        st.f_frsize as u64
    } else {
        st.f_bsize as u64
    };
    #[allow(clippy::unnecessary_cast)]
    let total_bytes = (st.f_blocks as u64).saturating_mul(frsize);
    #[allow(clippy::unnecessary_cast)]
    let avail_bytes = (st.f_bavail as u64).saturating_mul(frsize);
    Some(FsSpace {
        total_bytes,
        avail_bytes,
    })
}

#[cfg(not(unix))]
pub fn statvfs_space(_path: &Path) -> Option<FsSpace> {
    None
}

/// Strict platform gate: only activate in production when running as root on
/// Linux `emOS` with `/run` present.
pub fn is_emos_speaker_root() -> bool {
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
    #[cfg(target_os = "linux")]
    {
        if unsafe { libc::geteuid() } != 0 {
            return false;
        }
        if !Path::new("/run").is_dir() {
            return false;
        }
        fs::read_to_string("/etc/os-release")
            .ok()
            .is_some_and(|raw| is_emos_os_release(&raw))
    }
}

/// Truncate an existing regular file in place (`O_WRONLY | O_TRUNC`, no `O_CREAT`,
/// no symlink follow) if its size exceeds `cap_bytes`. Returns bytes reclaimed.
fn truncate_if_over_cap(path: &Path, cap_bytes: u64) -> io::Result<u64> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    if !meta.file_type().is_file() {
        return Ok(0);
    }
    let len = meta.len();
    if len <= cap_bytes {
        return Ok(0);
    }
    let mut opts = OpenOptions::new();
    opts.write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let _file = opts.open(path)?;
    Ok(len)
}

/// Remove a regular file (never following symlinks) if `remove` predicate holds.
fn remove_regular_if<F>(path: &Path, predicate: F) -> io::Result<u64>
where
    F: FnOnce(&fs::Metadata) -> bool,
{
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    if !meta.file_type().is_file() || !predicate(&meta) {
        return Ok(0);
    }
    let len = meta.len();
    fs::remove_file(path)?;
    Ok(len)
}

/// Execute one housekeeping pass using caller-supplied `FsSpace` and `now`
/// (deterministic entry point for unit tests).
pub fn run_once_with_space(
    policy: &HousekeeperPolicy,
    space: Option<FsSpace>,
    now: SystemTime,
    force_stale_probes: bool,
) -> SweepReport {
    let emergency = space.is_some_and(|s| {
        s.used_pct() >= policy.emergency_used_pct || s.avail_bytes < policy.emergency_free_bytes
    });
    let mut report = SweepReport {
        emergency,
        ..SweepReport::default()
    };

    // 1. Clean stale rotated `.1` backups first (frees space before anything else).
    for &(name, max_normal_bytes) in &policy.stale_backups {
        let path = policy.run_dir.join(name);
        if let Ok(reclaimed) =
            remove_regular_if(&path, |meta| emergency || meta.len() > max_normal_bytes)
        {
            if reclaimed > 0 {
                report.removed_files.push(name.to_string());
                report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(reclaimed);
            }
        }
    }

    // 2. Clean stranded `/run/hm-loop/*.pcm` tracks when no diagnostic is armed.
    if !policy.loop_dir.join("arm").exists() {
        if let Ok(entries) = fs::read_dir(&policy.loop_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let is_pcm = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("pcm"));
                if !is_pcm {
                    continue;
                }
                let ok_to_remove = |meta: &fs::Metadata| {
                    if force_stale_probes || emergency || policy.probe_stale_after.is_zero() {
                        return true;
                    }
                    match meta.modified() {
                        Ok(mtime) => match now.duration_since(mtime) {
                            Ok(age) => age >= policy.probe_stale_after,
                            // File mtime is at/ahead of `now` (e.g. flushed right after
                            // `now` was sampled or clock stepped backward by ntpd):
                            // treat as fresh and spare it during the grace window.
                            Err(_) => false,
                        },
                        Err(_) => false,
                    }
                };
                if let Ok(reclaimed) = remove_regular_if(&path, ok_to_remove) {
                    if reclaimed > 0 {
                        let label = entry.file_name().to_string_lossy().into_owned();
                        report.removed_files.push(format!("hm-loop/{label}"));
                        report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(reclaimed);
                    }
                }
            }
        }
    }

    // 3. Enforce caps on active logs via in-place O_WRONLY | O_TRUNC (preserving inodes).
    for &(name, normal_cap, emergency_cap) in &policy.capped_logs {
        let cap = if emergency { emergency_cap } else { normal_cap };
        let path = policy.run_dir.join(name);
        if let Ok(reclaimed) = truncate_if_over_cap(&path, cap) {
            if reclaimed > 0 {
                report.truncated_files.push(name.to_string());
                report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(reclaimed);
            }
        }
    }

    report
}

/// Execute one housekeeping pass against real `statvfs` space on `policy.run_dir`.
pub fn run_once(policy: &HousekeeperPolicy, force_stale_probes: bool) -> SweepReport {
    let space = statvfs_space(&policy.run_dir);
    run_once_with_space(policy, space, SystemTime::now(), force_stale_probes)
}

/// On root Linux `emOS` speakers, run an immediate startup sweep and spawn the
/// periodic 60s housekeeper task. No-op on macOS, non-root, Docker, or non-emOS Linux.
pub fn spawn_if_emos() {
    if !is_emos_speaker_root() {
        return;
    }
    let policy = HousekeeperPolicy::default_emos();
    // Fresh process startup: no diagnostic is in flight yet, so clear any
    // crash-stranded `arm` marker before sweeping stranded `.pcm` tracks.
    let _ = fs::remove_file(policy.loop_dir.join("arm"));
    let initial = run_once(&policy, true);
    if initial.did_work() {
        tracing::info!(
            emergency = initial.emergency,
            reclaimed_bytes = initial.reclaimed_bytes,
            truncated = %initial.truncated_files.join(","),
            removed = %initial.removed_files.join(","),
            "emOS /run startup housekeeper reclaimed tmpfs space"
        );
    }
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(SWEEP_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume the immediate first tick (startup sweep already ran above).
        interval.tick().await;
        loop {
            interval.tick().await;
            let report = run_once(&policy, false);
            if report.did_work() {
                tracing::info!(
                    emergency = report.emergency,
                    reclaimed_bytes = report.reclaimed_bytes,
                    truncated = %report.truncated_files.join(","),
                    removed = %report.removed_files.join(","),
                    "emOS /run housekeeper reclaimed tmpfs space"
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_run_root(label: &str) -> PathBuf {
        let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("hm-run-hk-{label}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("hm-loop")).unwrap();
        dir
    }

    fn test_policy(root: &Path) -> HousekeeperPolicy {
        HousekeeperPolicy {
            run_dir: root.to_path_buf(),
            loop_dir: root.join("hm-loop"),
            emergency_used_pct: 80,
            emergency_free_bytes: 768 * 1024,
            capped_logs: vec![
                ("net.log.1", 1024, 0),
                ("net.log", 1024, 0),
                ("hm-core.log", 2048, 0),
                ("hm-direct.log", 2048, 0),
            ],
            stale_backups: vec![("hm-core.log.1", 512), ("hm-direct.log.1", 512)],
            probe_stale_after: Duration::from_secs(30),
        }
    }

    #[test]
    fn detects_emos_os_release_strictly() {
        assert!(is_emos_os_release("NAME=emOS\nID=emos\nVERSION=1\n"));
        assert!(is_emos_os_release("ID=\"emos\"\n"));
        assert!(is_emos_os_release("  ID='emos'  \n"));
        assert!(is_emos_os_release("ID=emOS\n"));
        assert!(!is_emos_os_release("ID=ubuntu\n"));
        assert!(!is_emos_os_release("ID=emos-dev\n"));
        assert!(!is_emos_os_release(""));
    }

    #[test]
    fn fs_space_used_pct_handles_boundaries() {
        assert_eq!(
            FsSpace {
                total_bytes: 0,
                avail_bytes: 0
            }
            .used_pct(),
            0
        );
        assert_eq!(
            FsSpace {
                total_bytes: 4 * 1024 * 1024,
                avail_bytes: 4 * 1024 * 1024,
            }
            .used_pct(),
            0
        );
        assert_eq!(
            FsSpace {
                total_bytes: 4 * 1024 * 1024,
                avail_bytes: 800 * 1024,
            }
            .used_pct(),
            80
        );
        assert_eq!(
            FsSpace {
                total_bytes: 4 * 1024 * 1024,
                avail_bytes: 0,
            }
            .used_pct(),
            100
        );
    }

    #[test]
    fn truncates_over_cap_logs_in_place_preserving_inode_for_o_append_writers() {
        let root = temp_run_root("o-append");
        let policy = test_policy(&root);
        let net_log_1 = root.join("net.log.1");

        // Simulate busybox ntpd holding an open O_APPEND descriptor to /run/net.log.1.
        let mut ntpd_fd = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&net_log_1)
            .unwrap();
        ntpd_fd.write_all(&vec![b'x'; 2048]).unwrap();
        ntpd_fd.flush().unwrap();

        #[cfg(unix)]
        let orig_ino = {
            use std::os::unix::fs::MetadataExt;
            fs::metadata(&net_log_1).unwrap().ino()
        };

        let healthy_space = FsSpace {
            total_bytes: 4 * 1024 * 1024,
            avail_bytes: 3 * 1024 * 1024,
        };
        let report = run_once_with_space(&policy, Some(healthy_space), SystemTime::now(), false);
        assert!(!report.emergency);
        assert_eq!(report.truncated_files, vec!["net.log.1"]);
        assert_eq!(report.reclaimed_bytes, 2048);
        assert_eq!(fs::metadata(&net_log_1).unwrap().len(), 0);
        // Non-existent logs must NOT be created by truncation.
        assert!(!root.join("net.log").exists());
        assert!(!root.join("hm-core.log").exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                fs::metadata(&net_log_1).unwrap().ino(),
                orig_ino,
                "in-place truncation must preserve inode for open O_APPEND daemons"
            );
        }

        // Subsequent O_APPEND write from ntpd must land at offset 0 (size = 11, not 2059).
        ntpd_fd.write_all(b"after-trunc").unwrap();
        ntpd_fd.flush().unwrap();
        assert_eq!(fs::read(&net_log_1).unwrap(), b"after-trunc");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn emergency_mode_truncates_all_logs_and_removes_stale_backups() {
        let root = temp_run_root("emergency");
        let policy = test_policy(&root);

        // Files smaller than normal cap, but non-empty.
        fs::write(root.join("net.log.1"), b"ntpd-line\n").unwrap();
        fs::write(root.join("hm-core.log"), b"core-line\n").unwrap();
        fs::write(root.join("hm-direct.log"), b"direct-line\n").unwrap();
        fs::write(root.join("hm-core.log.1"), b"old-backup").unwrap();
        fs::write(root.join("hm-direct.log.1"), b"old-direct-backup").unwrap();

        let tight_space = FsSpace {
            total_bytes: 4 * 1024 * 1024,
            avail_bytes: 400 * 1024, // < 768 KiB and > 80% used
        };
        let report = run_once_with_space(&policy, Some(tight_space), SystemTime::now(), false);
        assert!(report.emergency);
        assert!(!root.join("hm-core.log.1").exists());
        assert!(!root.join("hm-direct.log.1").exists());
        // Active logs exist (inode preserved) and are truncated to 0 bytes.
        assert_eq!(fs::metadata(root.join("net.log.1")).unwrap().len(), 0);
        assert_eq!(fs::metadata(root.join("hm-core.log")).unwrap().len(), 0);
        assert_eq!(fs::metadata(root.join("hm-direct.log")).unwrap().len(), 0);
        assert!(report.reclaimed_bytes > 0);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn probe_pcm_cleanup_respects_arm_and_grace_window() {
        let root = temp_run_root("probe-pcm");
        let policy = test_policy(&root);
        let loop_dir = root.join("hm-loop");
        let write_pcm = loop_dir.join("write.pcm");
        let capture_pcm = loop_dir.join("capture.pcm");
        let arm = loop_dir.join("arm");

        fs::write(&write_pcm, vec![1u8; 4096]).unwrap();
        fs::write(&capture_pcm, vec![2u8; 4096]).unwrap();
        fs::write(&arm, b"").unwrap();

        let healthy = FsSpace {
            total_bytes: 4 * 1024 * 1024,
            avail_bytes: 3 * 1024 * 1024,
        };

        // 1) While `arm` exists, probe tracks must NOT be deleted even with force_stale_probes.
        let r1 = run_once_with_space(&policy, Some(healthy), SystemTime::now(), true);
        assert!(!r1.did_work());
        assert!(write_pcm.exists() && capture_pcm.exists());

        // 2) After `arm` is removed, fresh files inside the 30s grace window are spared on steady-state sweep.
        fs::remove_file(&arm).unwrap();
        let r2 = run_once_with_space(&policy, Some(healthy), SystemTime::now(), false);
        assert!(!r2.did_work());
        assert!(write_pcm.exists() && capture_pcm.exists());

        // 3) Once past the 30s grace window (or on startup force_stale_probes), stranded .pcm files are removed.
        let future = SystemTime::now() + Duration::from_secs(60);
        let r3 = run_once_with_space(&policy, Some(healthy), future, false);
        assert_eq!(r3.removed_files.len(), 2);
        assert_eq!(r3.reclaimed_bytes, 8192);
        assert!(!write_pcm.exists() && !capture_pcm.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn probe_pcm_cleanup_spares_future_mtime_during_grace_window() {
        let root = temp_run_root("probe-future-mtime");
        let policy = test_policy(&root);
        let write_pcm = root.join("hm-loop").join("write.pcm");
        fs::write(&write_pcm, vec![7u8; 2048]).unwrap();

        let healthy = FsSpace {
            total_bytes: 4 * 1024 * 1024,
            avail_bytes: 3 * 1024 * 1024,
        };
        // Simulate `now` sampled slightly BEFORE the file was flushed (or clock
        // stepped backward by ntpd): `now.duration_since(mtime)` returns Err.
        let earlier = SystemTime::now() - Duration::from_secs(5);
        let r_normal = run_once_with_space(&policy, Some(healthy), earlier, false);
        assert!(
            !r_normal.did_work() && write_pcm.exists(),
            "normal sweep must spare .pcm track whose mtime is ahead of `now`"
        );

        // Emergency mode still reclaims it unconditionally.
        let tight = FsSpace {
            total_bytes: 4 * 1024 * 1024,
            avail_bytes: 256 * 1024,
        };
        let r_emerg = run_once_with_space(&policy, Some(tight), earlier, false);
        assert!(r_emerg.emergency && !write_pcm.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_target_is_never_truncated_or_deleted() {
        use std::os::unix::fs::symlink;

        let root = temp_run_root("symlink");
        let policy = test_policy(&root);
        let victim = root.join("innocent.txt");
        fs::write(&victim, vec![b'z'; 4096]).unwrap();
        symlink(&victim, root.join("net.log.1")).unwrap();
        symlink(&victim, root.join("hm-core.log.1")).unwrap();

        let tight = FsSpace {
            total_bytes: 4 * 1024 * 1024,
            avail_bytes: 100 * 1024,
        };
        let report = run_once_with_space(&policy, Some(tight), SystemTime::now(), true);
        assert!(!report.did_work());
        assert_eq!(fs::metadata(&victim).unwrap().len(), 4096);

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn real_statvfs_reports_nonzero_space_on_temp_dir() {
        let space = statvfs_space(&std::env::temp_dir()).expect("statvfs on temp_dir");
        assert!(space.total_bytes > 0);
        assert!(space.used_pct() <= 100);
    }
}
