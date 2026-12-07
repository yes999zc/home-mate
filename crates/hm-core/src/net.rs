//! Speaker-side network bootstrap pieces (stage C1).
//!
//! Two problems specific to running hm-core on the dot2-d speaker:
//!
//! 1. **DNS**: this network's router does not answer the speaker's UDP/TCP 53
//!    (verified 2026-11-08: ICMP + TCP 80/443 to the internet work, all DNS
//!    fails). HTTPS 443 is open, so resolution goes over DoH to a fixed IP —
//!    no bootstrap name lookup needed. Selected with `HM_RESOLVER=doh`;
//!    default stays `system` (Mac/NAS deployments keep the OS resolver).
//! 2. **Clock**: a cold-booted speaker has no time source until a core sends
//!    `time_set` — but the on-speaker core IS that core, and cloud TLS needs
//!    a sane clock first. `HM_TIME_BOOTSTRAP=1` fetches a `Date` header over
//!    plain HTTP from a fixed IP before anything else starts.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// DoH base URL (IP literal on purpose: no recursive lookup, works when the
/// host resolver is broken). Overridable for tests via `HM_DOH_URL`.
pub const DEFAULT_DOH_URL: &str = "https://223.5.5.5/resolve";

const CACHE_TTL: Duration = Duration::from_secs(60);

/// Attach the configured resolver to a client builder (no-op unless
/// `HM_RESOLVER=doh`). All outbound service clients go through this so the
/// speaker deployment gets DoH everywhere with one env var.
pub fn apply_resolver(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    match std::env::var("HM_RESOLVER").as_deref() {
        Ok("doh") => builder.dns_resolver(std::sync::Arc::new(DohResolver::from_env())),
        _ => builder,
    }
}

/// Resolve hostnames over the AliDNS DoH JSON API, with a small TTL cache.
pub struct DohResolver {
    http: reqwest::Client,
    base_url: String,
    cache: std::sync::Arc<Mutex<HashMap<String, (Vec<SocketAddr>, Instant)>>>,
}

#[derive(serde::Deserialize)]
struct DohAnswer {
    #[serde(default, rename = "type")]
    r#type: u32,
    #[serde(default)]
    data: String,
}

// AliDNS /resolve uses capitalized keys (Status/Answer) — verified against
// the live endpoint 2026-11-08; the mock in tests pins the same shape.
#[derive(serde::Deserialize)]
struct DohResponse {
    #[serde(default, rename = "Status")]
    status: u32,
    #[serde(default, rename = "Answer")]
    answer: Vec<DohAnswer>,
}

impl DohResolver {
    pub fn from_env() -> Self {
        Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .expect("reqwest client"),
            base_url: std::env::var("HM_DOH_URL").unwrap_or_else(|_| DEFAULT_DOH_URL.into()),
            cache: std::sync::Arc::new(Mutex::new(HashMap::new())),
        }
    }

    async fn lookup(
        http: reqwest::Client,
        base_url: String,
        host: String,
    ) -> Result<Vec<SocketAddr>, String> {
        let resp: DohResponse = http
            .get(&base_url)
            .query(&[("name", host.as_str()), ("type", "A")])
            .send()
            .await
            .map_err(|e| format!("doh request: {e}"))?
            .error_for_status()
            .map_err(|e| format!("doh status: {e}"))?
            .json()
            .await
            .map_err(|e| format!("doh body: {e}"))?;
        if resp.status != 0 {
            return Err(format!("doh status={}", resp.status));
        }
        let addrs: Vec<SocketAddr> = resp
            .answer
            .into_iter()
            .filter(|a| a.r#type == 1) // A records; the speaker is IPv4-only today
            .filter_map(|a| {
                let ip = a.data.parse().ok()?;
                Some(SocketAddr::new(ip, 0))
            })
            .collect();
        if addrs.is_empty() {
            return Err(format!("doh: no A records for {host}"));
        }
        Ok(addrs)
    }
}

impl reqwest::dns::Resolve for DohResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        // The returned future is 'static: clone the pieces it needs.
        let http = self.http.clone();
        let base_url = self.base_url.clone();
        let cache = self.cache.clone();
        let host = name.as_str().to_string();
        Box::pin(async move {
            if let Ok(cache) = cache.lock() {
                if let Some((addrs, at)) = cache.get(&host) {
                    if at.elapsed() < CACHE_TTL {
                        let addrs = addrs.clone();
                        return Ok(Box::new(addrs.into_iter())
                            as Box<dyn Iterator<Item = SocketAddr> + Send>);
                    }
                }
            }
            let addrs = Self::lookup(http, base_url, host.clone())
                .await
                .map_err(|e| {
                    tracing::warn!("doh resolve {host} failed: {e}");
                    e
                })?;
            if let Ok(mut cache) = cache.lock() {
                cache.insert(host, (addrs.clone(), Instant::now()));
                // Keep the cache bounded: it only ever holds service hostnames.
                if cache.len() > 32 {
                    cache.retain(|_, (_, at)| at.elapsed() < CACHE_TTL);
                }
            }
            Ok(Box::new(addrs.into_iter()) as Box<dyn Iterator<Item = SocketAddr> + Send>)
        })
    }
}

/// Parse an RFC 7231 HTTP-date (`Sun, 06 Nov 1994 08:49:37 GMT`) to unix secs.
pub fn parse_http_date(s: &str) -> Option<i64> {
    // Monotonic month table keeps this dependency-free.
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let s = s.trim();
    // "Sun, 06 Nov 1994 08:49:37 GMT" -> drop weekday.
    let rest = s.split_once(", ").map(|(_, r)| r).unwrap_or(s);
    let mut parts = rest.split_whitespace();
    let day: i64 = parts.next()?.parse().ok()?;
    let mon_str = parts.next()?;
    let mon = MONTHS.iter().position(|m| *m == mon_str)? as i64;
    let year: i64 = parts.next()?.parse().ok()?;
    let mut hms = parts.next()?.split(':');
    let hour: i64 = hms.next()?.parse().ok()?;
    let min: i64 = hms.next()?.parse().ok()?;
    let sec: i64 = hms.next()?.parse().ok()?;
    // Days since epoch (civil-from-days algorithm, Howard Hinnant).
    let y = if mon < 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (mon + 10) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + hour * 3600 + min * 60 + sec)
}

/// Lower bound for clock bootstrap sanity (`2025-01-01T00:00:00Z`).
pub const MIN_SANE_UNIX_SECS: i64 = 1_735_689_600;
/// Upper bound for clock bootstrap sanity (`2036-01-01T00:00:00Z`).
pub const MAX_SANE_UNIX_SECS: i64 = 2_082_758_400;

/// True when `unix_secs` falls inside the trusted clock-bootstrap window.
pub fn is_sane_bootstrap_time(unix_secs: i64) -> bool {
    (MIN_SANE_UNIX_SECS..=MAX_SANE_UNIX_SECS).contains(&unix_secs)
}

/// True when the system clock is too old to trust for TLS (a cold-booted
/// speaker sits in 2010 until something sets the clock).
pub fn clock_needs_bootstrap(now: SystemTime) -> bool {
    now.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() < MIN_SANE_UNIX_SECS as u64)
        .unwrap_or(true)
}

/// Fetch a `Date` header over plain HTTP from a fixed IP and return unix secs.
/// Plain HTTP on purpose: no TLS (clock not trusted yet), no DNS (may be
/// broken), only a TCP dial + one response header.
pub async fn fetch_http_date(url: &str) -> Result<i64, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("http date request: {e}"))?;
    let date = resp
        .headers()
        .get(reqwest::header::DATE)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| "no Date header".to_string())?;
    parse_http_date(date).ok_or_else(|| format!("unparseable Date: {date}"))
}

/// Set the system clock (root only). Rejects timestamps outside
/// `[MIN_SANE_UNIX_SECS, MAX_SANE_UNIX_SECS]` before invoking `settimeofday`.
pub fn set_system_clock(unix_secs: i64) -> Result<(), String> {
    if !is_sane_bootstrap_time(unix_secs) {
        return Err(format!(
            "timestamp {unix_secs} outside sane window [{MIN_SANE_UNIX_SECS}..={MAX_SANE_UNIX_SECS}]"
        ));
    }
    let tv = libc::timeval {
        tv_sec: unix_secs as libc::time_t,
        tv_usec: 0,
    };
    // Safety: plain syscall wrapper with a valid timeval.
    let rc = unsafe { libc::settimeofday(&tv, std::ptr::null()) };
    if rc == 0 {
        Ok(())
    } else {
        Err(format!(
            "settimeofday rc={rc} errno={}",
            std::io::Error::last_os_error()
        ))
    }
}

/// Startup time bootstrap: when `HM_TIME_BOOTSTRAP=1` and the clock is bad,
/// pull a Date header and settimeofday. Bounded and best-effort — failures
/// are logged, never fatal.
pub async fn time_bootstrap_if_needed() -> Option<i64> {
    if std::env::var("HM_TIME_BOOTSTRAP").ok().as_deref() != Some("1") {
        return None;
    }
    let now = SystemTime::now();
    if !clock_needs_bootstrap(now) {
        return None;
    }
    let url = std::env::var("HM_TIME_DATE_URL").unwrap_or_else(|_| "http://223.5.5.5/".into());
    match fetch_http_date(&url).await {
        Ok(secs) if !is_sane_bootstrap_time(secs) => {
            tracing::warn!(
                "time bootstrap: rejecting out-of-window timestamp {secs} from {url} (expected [{MIN_SANE_UNIX_SECS}..={MAX_SANE_UNIX_SECS}])"
            );
            None
        }
        Ok(secs) => match set_system_clock(secs) {
            Ok(()) => {
                tracing::info!("time bootstrap: clock set to {secs} via {url}");
                Some(secs)
            }
            Err(e) => {
                tracing::warn!("time bootstrap: got {secs} but settimeofday failed: {e}");
                None
            }
        },
        Err(e) => {
            tracing::warn!("time bootstrap: {e}");
            None
        }
    }
}

/// Seconds between NTP epoch (1900-01-01) and Unix epoch (1970-01-01).
const NTP_EPOCH_DELTA_SECS: i64 = 2_208_988_800;
/// Default SNTP servers for embedded speakers: domestic NTP hostnames resolved
/// via DoH when `HM_RESOLVER=doh`, plus direct IP fallbacks in case DNS/DoH is
/// unavailable. Overridable with `HM_NTP_SERVERS` (comma-separated).
const DEFAULT_NTP_SERVERS: &str = "ntp.aliyun.com,ntp.tencent.com,203.107.6.88,119.29.26.206";
const DEFAULT_NTP_INTERVAL_SECS: u64 = 1_800;
const MIN_NTP_INTERVAL_SECS: u64 = 60;
const NTP_RETRY_BACKOFF_SECS: &[u64] = &[120, 300, 900, 1_800];
const NTP_INITIAL_DELAY_SECS: u64 = 10;
const NTP_QUERY_TIMEOUT: Duration = Duration::from_secs(3);
const NTP_ALIGNED_THRESHOLD_US: i64 = 25_000;
const NTP_SLEW_MAX_OFFSET_US: i64 = 500_000;
const NTP_MAX_DELAY_US: i64 = 1_000_000;
const NTP_STEP_CONSISTENCY_US: i64 = 200_000;

/// Latest periodic SNTP clock-sync observation, exposed on `/api/v0/status`.
#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct ClockSyncSnapshot {
    pub enabled: bool,
    pub last_sync_ms: u64,
    pub server: String,
    pub offset_ms: i64,
    pub delay_ms: i64,
    pub stratum: u8,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

static CLOCK_SYNC_STATE: OnceLock<Mutex<Option<ClockSyncSnapshot>>> = OnceLock::new();

/// Latest periodic SNTP sync status (`None` when periodic SNTP is disabled or
/// has not completed its first sample yet).
pub fn clock_sync_snapshot() -> Option<ClockSyncSnapshot> {
    CLOCK_SYNC_STATE
        .get()
        .and_then(|m| m.lock().ok())
        .and_then(|g| g.clone())
}

fn record_clock_sync(snap: ClockSyncSnapshot) {
    let lock = CLOCK_SYNC_STATE.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = lock.lock() {
        *g = Some(snap);
    }
}

/// Pure policy check for periodic SNTP sync:
/// - `HM_NTP_SYNC` (`1|true|yes` vs `0|false|no`) takes precedence.
/// - Otherwise enabled automatically when `HM_TIME_BOOTSTRAP=1` (embedded
///   speaker deployments whose router drops UDP/53 DNS and breaks stock `ntpd`).
pub fn ntp_sync_enabled_from(ntp_env: Option<&str>, bootstrap_env: Option<&str>) -> bool {
    if let Some(raw) = ntp_env {
        match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" => return true,
            "0" | "false" | "no" => return false,
            _ => {}
        }
    }
    bootstrap_env.map(str::trim) == Some("1")
}

pub fn ntp_sync_enabled() -> bool {
    let ntp = std::env::var("HM_NTP_SYNC").ok();
    let boot = std::env::var("HM_TIME_BOOTSTRAP").ok();
    ntp_sync_enabled_from(ntp.as_deref(), boot.as_deref())
}

/// Validated RFC 4330 SNTP measurement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SntpSample {
    /// Estimated `server_time - local_time` in microseconds.
    pub offset_us: i64,
    /// Round-trip network delay in microseconds.
    pub delay_us: i64,
    pub stratum: u8,
    /// Estimated true Unix time at receive instant (`T4 + offset`) in microseconds.
    pub target_unix_us: i64,
}

fn system_unix_us() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

/// Convert Unix microseconds to NTP `(seconds, fraction)` (RFC 4330 §3).
pub fn unix_us_to_ntp_ts(unix_us: i64) -> Option<(u32, u32)> {
    let unix_secs = unix_us.div_euclid(1_000_000);
    let rem_us = unix_us.rem_euclid(1_000_000) as u128;
    let ntp_secs = unix_secs.checked_add(NTP_EPOCH_DELTA_SECS)?;
    let sec = u32::try_from(ntp_secs).ok()?;
    let frac = ((rem_us << 32) / 1_000_000) as u32;
    Some((sec, frac))
}

/// Convert NTP `(seconds, fraction)` to Unix microseconds.
pub fn ntp_ts_to_unix_us(sec: u32, frac: u32) -> i64 {
    let unix_secs = (sec as i64) - NTP_EPOCH_DELTA_SECS;
    let us = (((frac as u128) * 1_000_000) >> 32) as i64;
    unix_secs * 1_000_000 + us
}

/// Build a 48-byte RFC 4330 SNTP v4 client request carrying transmit timestamp `T1`.
pub fn build_sntp_request(t1_sec: u32, t1_frac: u32) -> [u8; 48] {
    let mut buf = [0u8; 48];
    buf[0] = 0x23; // LI=0, VN=4, Mode=3 (client)
    buf[40..44].copy_from_slice(&t1_sec.to_be_bytes());
    buf[44..48].copy_from_slice(&t1_frac.to_be_bytes());
    buf
}

/// Validate and parse a 48-byte RFC 4330 SNTP server reply using client send/receive
/// timestamps `T1` and `T4`.
pub fn parse_sntp_reply(
    buf: &[u8],
    t1_sec: u32,
    t1_frac: u32,
    t1_unix_us: i64,
    t4_unix_us: i64,
) -> Result<SntpSample, String> {
    if buf.len() < 48 {
        return Err(format!("sntp short packet: {} bytes", buf.len()));
    }
    let li = (buf[0] >> 6) & 0x3;
    let mode = buf[0] & 0x7;
    let stratum = buf[1];
    if mode != 4 {
        return Err(format!("sntp unexpected mode={mode}"));
    }
    if li == 3 {
        return Err("sntp server reports unsynchronized (LI=3)".into());
    }
    if stratum == 0 || stratum > 15 {
        return Err(format!("sntp invalid stratum={stratum}"));
    }
    let orig_sec = u32::from_be_bytes([buf[24], buf[25], buf[26], buf[27]]);
    let orig_frac = u32::from_be_bytes([buf[28], buf[29], buf[30], buf[31]]);
    if orig_sec != t1_sec || orig_frac != t1_frac {
        return Err("sntp originate timestamp mismatch".into());
    }
    let rx_sec = u32::from_be_bytes([buf[32], buf[33], buf[34], buf[35]]);
    let rx_frac = u32::from_be_bytes([buf[36], buf[37], buf[38], buf[39]]);
    let tx_sec = u32::from_be_bytes([buf[40], buf[41], buf[42], buf[43]]);
    let tx_frac = u32::from_be_bytes([buf[44], buf[45], buf[46], buf[47]]);
    if tx_sec == 0 {
        return Err("sntp server transmit timestamp is zero".into());
    }

    let t2 = ntp_ts_to_unix_us(rx_sec, rx_frac);
    let t3 = ntp_ts_to_unix_us(tx_sec, tx_frac);
    let delay_us = (t4_unix_us - t1_unix_us) - (t3 - t2);
    if !(0..=NTP_MAX_DELAY_US).contains(&delay_us) {
        return Err(format!("sntp unreasonable delay_us={delay_us}"));
    }
    let offset_us = ((t2 - t1_unix_us) + (t3 - t4_unix_us)) / 2;
    let target_unix_us = t4_unix_us.saturating_add(offset_us);
    let target_secs = target_unix_us.div_euclid(1_000_000);
    if !is_sane_bootstrap_time(target_secs) {
        return Err(format!(
            "sntp target unix_secs={target_secs} outside sane window"
        ));
    }
    Ok(SntpSample {
        offset_us,
        delay_us,
        stratum,
        target_unix_us,
    })
}

/// Perform one UDP SNTP v4 query against `addr`.
pub async fn query_sntp_addr(addr: SocketAddr, timeout: Duration) -> Result<SntpSample, String> {
    let bind_addr = if addr.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let sock = tokio::net::UdpSocket::bind(bind_addr)
        .await
        .map_err(|e| format!("sntp bind: {e}"))?;
    sock.connect(addr)
        .await
        .map_err(|e| format!("sntp connect {addr}: {e}"))?;
    let t1_unix_us = system_unix_us();
    let (t1_sec, t1_frac) =
        unix_us_to_ntp_ts(t1_unix_us).ok_or_else(|| "sntp local clock out of range".to_string())?;
    let req = build_sntp_request(t1_sec, t1_frac);
    sock.send(&req)
        .await
        .map_err(|e| format!("sntp send {addr}: {e}"))?;
    let mut resp = [0u8; 64];
    let n = tokio::time::timeout(timeout, sock.recv(&mut resp))
        .await
        .map_err(|_| format!("sntp timeout waiting for {addr}"))?
        .map_err(|e| format!("sntp recv {addr}: {e}"))?;
    let t4_unix_us = system_unix_us();
    parse_sntp_reply(&resp[..n], t1_sec, t1_frac, t1_unix_us, t4_unix_us)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClockAdjust {
    Slew(i64),
    Step(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SntpCycleOutcome {
    ok: bool,
    disable: bool,
}

#[derive(Debug)]
enum ClockApplyError {
    PermissionDenied,
    Other(String),
}

#[cfg(unix)]
fn is_perm_errno(err: &std::io::Error) -> bool {
    matches!(err.raw_os_error(), Some(libc::EPERM | libc::EACCES))
}

/// Smoothly slew the system clock by `offset_us` via `adjtime(2)` so audio
/// timelines and monotonic timers never observe a step jump.
/// Android Bionic does not export `adjtime(2)` (and unrooted companion apps
/// lack `CAP_SYS_TIME` anyway).
#[cfg(all(unix, not(target_os = "android")))]
fn slew_system_clock_us(offset_us: i64) -> Result<(), ClockApplyError> {
    let tv = libc::timeval {
        tv_sec: (offset_us / 1_000_000) as _,
        tv_usec: (offset_us % 1_000_000) as _,
    };
    let rc = unsafe { libc::adjtime(&tv, std::ptr::null_mut()) };
    if rc == 0 {
        Ok(())
    } else {
        let err = std::io::Error::last_os_error();
        if is_perm_errno(&err) {
            Err(ClockApplyError::PermissionDenied)
        } else {
            Err(ClockApplyError::Other(format!("adjtime rc={rc}: {err}")))
        }
    }
}

#[cfg(not(all(unix, not(target_os = "android"))))]
fn slew_system_clock_us(_offset_us: i64) -> Result<(), ClockApplyError> {
    Err(ClockApplyError::PermissionDenied)
}

/// Step the system clock to `unix_us` with microsecond precision via `settimeofday(2)`.
#[cfg(unix)]
fn set_system_clock_us(unix_us: i64) -> Result<(), ClockApplyError> {
    let unix_secs = unix_us.div_euclid(1_000_000);
    let rem_us = unix_us.rem_euclid(1_000_000);
    if !is_sane_bootstrap_time(unix_secs) {
        return Err(ClockApplyError::Other(format!(
            "timestamp {unix_secs} outside sane window [{MIN_SANE_UNIX_SECS}..={MAX_SANE_UNIX_SECS}]"
        )));
    }
    let tv = libc::timeval {
        tv_sec: unix_secs as _,
        tv_usec: rem_us as _,
    };
    let rc = unsafe { libc::settimeofday(&tv, std::ptr::null()) };
    if rc == 0 {
        Ok(())
    } else {
        let err = std::io::Error::last_os_error();
        if is_perm_errno(&err) {
            Err(ClockApplyError::PermissionDenied)
        } else {
            Err(ClockApplyError::Other(format!(
                "settimeofday rc={rc}: {err}"
            )))
        }
    }
}

#[cfg(not(unix))]
fn set_system_clock_us(_unix_us: i64) -> Result<(), ClockApplyError> {
    Err(ClockApplyError::PermissionDenied)
}

fn parse_ntp_host_port(entry: &str) -> Option<(String, u16)> {
    let s = entry.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(addr) = s.parse::<SocketAddr>() {
        return Some((addr.ip().to_string(), addr.port()));
    }
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Some((ip.to_string(), 123));
    }
    if let Some((host, port_s)) = s.rsplit_once(':') {
        if let Ok(port) = port_s.parse::<u16>() {
            if !host.trim().is_empty() && port > 0 {
                return Some((host.trim().to_string(), port));
            }
        }
    }
    Some((s.to_string(), 123))
}

async fn resolve_ntp_addrs(entry: &str, doh: Option<&DohResolver>) -> Vec<SocketAddr> {
    let Some((host, port)) = parse_ntp_host_port(entry) else {
        return Vec::new();
    };
    if let Ok(ip) = host.parse::<IpAddr>() {
        return vec![SocketAddr::new(ip, port)];
    }
    if let Some(resolver) = doh {
        return match DohResolver::lookup(
            resolver.http.clone(),
            resolver.base_url.clone(),
            host.clone(),
        )
        .await
        {
            Ok(addrs) => addrs
                .into_iter()
                .map(|a| SocketAddr::new(a.ip(), port))
                .collect(),
            // Do NOT fall through to system UDP/53 DNS when DoH is active:
            // routers that blackhole port 53 stall `lookup_host` for 10-15 s
            // per hostname. Return empty so failover reaches IP peers directly.
            Err(_) => Vec::new(),
        };
    }
    let resolved = match tokio::net::lookup_host((host.as_str(), port)).await {
        Ok(iter) => {
            let mut v4 = Vec::new();
            let mut v6 = Vec::new();
            for a in iter {
                if a.is_ipv4() {
                    v4.push(a);
                } else {
                    v6.push(a);
                }
            }
            v4.extend(v6);
            v4
        }
        Err(_) => Vec::new(),
    };
    resolved
}

async fn sample_configured_ntp(
    servers: &[String],
    doh: Option<&DohResolver>,
) -> Result<(String, SocketAddr, SntpSample), String> {
    let mut last_err = "no NTP servers configured".to_string();
    for entry in servers {
        let addrs = resolve_ntp_addrs(entry, doh).await;
        if addrs.is_empty() {
            last_err = format!("could not resolve NTP server '{entry}'");
            continue;
        }
        for addr in addrs.into_iter().take(2) {
            match query_sntp_addr(addr, NTP_QUERY_TIMEOUT).await {
                Ok(sample) => return Ok((entry.clone(), addr, sample)),
                Err(e) => last_err = e,
            }
        }
    }
    Err(last_err)
}

fn apply_system_clock_adjust(adj: ClockAdjust) -> Result<(), ClockApplyError> {
    match adj {
        ClockAdjust::Slew(offset_us) => slew_system_clock_us(offset_us),
        ClockAdjust::Step(target_unix_us) => set_system_clock_us(target_unix_us),
    }
}

async fn run_sntp_sync_cycle(servers: &[String], doh: Option<&DohResolver>) -> SntpCycleOutcome {
    run_sntp_sync_cycle_with(
        servers,
        doh,
        Duration::from_millis(300),
        apply_system_clock_adjust,
    )
    .await
}

async fn run_sntp_sync_cycle_with<F>(
    servers: &[String],
    doh: Option<&DohResolver>,
    confirm_delay: Duration,
    mut apply: F,
) -> SntpCycleOutcome
where
    F: FnMut(ClockAdjust) -> Result<(), ClockApplyError>,
{
    let now_ms = crate::id::now_ms();
    let (label, addr, sample) = match sample_configured_ntp(servers, doh).await {
        Ok(res) => res,
        Err(e) => {
            tracing::warn!(error = %e, "sntp clock sync: all servers failed");
            record_clock_sync(ClockSyncSnapshot {
                enabled: true,
                last_sync_ms: now_ms,
                server: String::new(),
                offset_ms: 0,
                delay_ms: 0,
                stratum: 0,
                action: "failed".into(),
                detail: Some(e),
            });
            return SntpCycleOutcome {
                ok: false,
                disable: false,
            };
        }
    };

    let offset_ms = sample.offset_us / 1_000;
    let delay_ms = sample.delay_us / 1_000;
    let abs_us = sample.offset_us.abs();

    if abs_us < NTP_ALIGNED_THRESHOLD_US {
        tracing::debug!(
            server = %label,
            addr = %addr,
            offset_ms,
            delay_ms,
            stratum = sample.stratum,
            "sntp clock sync: aligned"
        );
        record_clock_sync(ClockSyncSnapshot {
            enabled: true,
            last_sync_ms: crate::id::now_ms(),
            server: label,
            offset_ms,
            delay_ms,
            stratum: sample.stratum,
            action: "aligned".into(),
            detail: None,
        });
        return SntpCycleOutcome {
            ok: true,
            disable: false,
        };
    }

    let apply_res = if abs_us <= NTP_SLEW_MAX_OFFSET_US {
        apply(ClockAdjust::Slew(sample.offset_us))
            .map(|()| ("slewed", sample.offset_us, sample.delay_us))
    } else {
        // Large offset (>500 ms): require a second consistent sample before stepping
        // so a single transient network spike never jumps the wall clock.
        if !confirm_delay.is_zero() {
            tokio::time::sleep(confirm_delay).await;
        }
        let other_servers: Vec<String> = servers.iter().filter(|s| *s != &label).cloned().collect();
        let confirm_res = if !other_servers.is_empty() {
            match sample_configured_ntp(&other_servers, doh).await {
                Ok((_, _, confirm)) => Ok(confirm),
                Err(_) => query_sntp_addr(addr, NTP_QUERY_TIMEOUT).await,
            }
        } else {
            query_sntp_addr(addr, NTP_QUERY_TIMEOUT).await
        };
        match confirm_res {
            Ok(confirm)
                if (confirm.offset_us - sample.offset_us).abs() <= NTP_STEP_CONSISTENCY_US =>
            {
                apply(ClockAdjust::Step(confirm.target_unix_us))
                    .map(|()| ("stepped", confirm.offset_us, confirm.delay_us))
            }
            Ok(confirm) => Err(ClockApplyError::Other(format!(
                "inconsistent step confirmation ({} ms vs {} ms)",
                sample.offset_us / 1_000,
                confirm.offset_us / 1_000
            ))),
            Err(e) => Err(ClockApplyError::Other(format!(
                "step confirmation failed: {e}"
            ))),
        }
    };

    match apply_res {
        Ok((action, eff_off_us, eff_delay_us)) => {
            tracing::info!(
                server = %label,
                addr = %addr,
                action,
                offset_ms = eff_off_us / 1_000,
                delay_ms = eff_delay_us / 1_000,
                stratum = sample.stratum,
                "sntp clock sync applied"
            );
            record_clock_sync(ClockSyncSnapshot {
                enabled: true,
                last_sync_ms: crate::id::now_ms(),
                server: label,
                offset_ms: eff_off_us / 1_000,
                delay_ms: eff_delay_us / 1_000,
                stratum: sample.stratum,
                action: action.into(),
                detail: None,
            });
            SntpCycleOutcome {
                ok: true,
                disable: false,
            }
        }
        Err(ClockApplyError::PermissionDenied) => {
            tracing::info!(
                server = %label,
                offset_ms,
                "sntp clock sync: no privilege to adjust system clock (EPERM); disabling periodic sync"
            );
            record_clock_sync(ClockSyncSnapshot {
                enabled: false,
                last_sync_ms: crate::id::now_ms(),
                server: label,
                offset_ms,
                delay_ms,
                stratum: sample.stratum,
                action: "eperm_disabled".into(),
                detail: Some("process lacks root/CAP_SYS_TIME".into()),
            });
            SntpCycleOutcome {
                ok: false,
                disable: true,
            }
        }
        Err(ClockApplyError::Other(e)) => {
            tracing::warn!(server = %label, offset_ms, error = %e, "sntp clock sync adjust failed");
            record_clock_sync(ClockSyncSnapshot {
                enabled: true,
                last_sync_ms: crate::id::now_ms(),
                server: label,
                offset_ms,
                delay_ms,
                stratum: sample.stratum,
                action: "failed".into(),
                detail: Some(e),
            });
            SntpCycleOutcome {
                ok: false,
                disable: false,
            }
        }
    }
}

fn next_sntp_wait_secs(ok: bool, consecutive_failures: &mut usize, interval_secs: u64) -> u64 {
    if ok {
        *consecutive_failures = 0;
        interval_secs
    } else {
        let idx = (*consecutive_failures).min(NTP_RETRY_BACKOFF_SECS.len() - 1);
        let wait = NTP_RETRY_BACKOFF_SECS[idx];
        *consecutive_failures = consecutive_failures.saturating_add(1);
        wait
    }
}

/// Spawn a lightweight periodic SNTP v4 clock-sync background task on embedded
/// speaker deployments (`HM_TIME_BOOTSTRAP=1` or `HM_NTP_SYNC=1`).
///
/// Resolves NTP hostnames via `DohResolver` when `HM_RESOLVER=doh` (so Dot2
/// units behind routers that drop UDP/53 DNS stay synchronized within `< 25 ms`),
/// slews small offsets via `adjtime(2)`, requires two consistent samples before
/// stepping large offsets, and exits quietly if the process lacks `CAP_SYS_TIME`.
pub fn spawn_ntp_sync_if_enabled() {
    if !ntp_sync_enabled() {
        return;
    }
    let servers: Vec<String> = std::env::var("HM_NTP_SERVERS")
        .unwrap_or_else(|_| DEFAULT_NTP_SERVERS.to_string())
        .split([',', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if servers.is_empty() {
        return;
    }
    let interval_secs = std::env::var("HM_NTP_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_NTP_INTERVAL_SECS)
        .max(MIN_NTP_INTERVAL_SECS);
    let use_doh = std::env::var("HM_RESOLVER").ok().as_deref() == Some("doh");

    tokio::spawn(async move {
        let doh = use_doh.then(DohResolver::from_env);
        tokio::time::sleep(Duration::from_secs(NTP_INITIAL_DELAY_SECS)).await;
        let mut consecutive_failures = 0usize;
        loop {
            let outcome = run_sntp_sync_cycle(&servers, doh.as_ref()).await;
            if outcome.disable {
                break;
            }
            let wait = next_sntp_wait_secs(outcome.ok, &mut consecutive_failures, interval_secs);
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
    });
}

/// RFC1918 + Tailscale CGNAT private CIDRs permitted when opening speaker
/// firewall ports (`tcp/8932`, `udp/8933`). Public internet (`0.0.0.0/0`) is
/// never opened.
pub const PRIVATE_LAN_CIDRS: &[&str] = &[
    "192.168.0.0/16",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "100.64.0.0/10",
];

/// True iff `ip` falls within RFC1918 (`10.0.0.0/8`, `172.16.0.0/12`,
/// `192.168.0.0/16`) or Tailscale CGNAT (`100.64.0.0/10`). Handles
/// IPv4-mapped IPv6 (`::ffff:x.x.x.x`). Public IPs, loopback, link-local,
/// multicast, and global IPv6 always return `false`.
pub fn is_private_lan_ip(ip: std::net::IpAddr) -> bool {
    let v4 = match ip {
        std::net::IpAddr::V4(v4) => v4,
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4,
            None => return false,
        },
    };
    let [a, b, _, _] = v4.octets();
    a == 10
        || (a == 192 && b == 168)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 100 && (64..=127).contains(&b))
}

/// True iff `ip` is an IPv6 Unique Local Address (`fc00::/7`).
pub fn is_ipv6_ula(ip: std::net::IpAddr) -> bool {
    matches!(ip, std::net::IpAddr::V6(v6) if (v6.segments()[0] & 0xfe00) == 0xfc00)
}

/// True iff `ip` is a Carrier-Grade NAT / Tailscale / WireGuard overlay address
/// (`100.64.0.0/10` or IPv4-mapped `::ffff:100.64.0.0/10`). RFC1918 home LAN
/// addresses (`192.168.0.0/16`, `10.0.0.0/8`, `172.16.0.0/12`) and loopback
/// return `false` so local LAN Wi-Fi clients keep native lossless sample rates.
pub fn is_cgnat_vpn_ip(ip: std::net::IpAddr) -> bool {
    let v4 = match ip {
        std::net::IpAddr::V4(v4) => v4,
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4,
            None => return false,
        },
    };
    let [a, b, _, _] = v4.octets();
    a == 100 && (64..=127).contains(&b)
}

/// Query the Linux kernel's smoothed TCP round-trip time (`tcpi_rtt`, in
/// microseconds) for a live gateway socket. Returns `None` on non-Linux hosts
/// or before the kernel has recorded a non-zero RTT sample.
pub fn tcp_smoothed_rtt_us(stream: &tokio::net::TcpStream) -> Option<u32> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = stream;
        None
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let mut info: libc::tcp_info = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::tcp_info>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_INFO,
                (&mut info as *mut libc::tcp_info).cast::<libc::c_void>(),
                &mut len,
            )
        };
        let min_bytes = std::mem::offset_of!(libc::tcp_info, tcpi_rtt) + std::mem::size_of::<u32>();
        if rc == 0 && (len as usize) >= min_bytes && info.tcpi_rtt > 0 {
            Some(info.tcpi_rtt)
        } else {
            None
        }
    }
}

/// Cap kernel-queued unsent TCP bytes (`TCP_NOTSENT_LOWAT`) on non-loopback
/// gateway sockets so bulk media chunks stay in user-space priority queues
/// (where `Control`/`Voice` frames preempt them) without shrinking `SO_SNDBUF`
/// or throttling LAN Hi-Fi bandwidth-delay product (`#297`).
/// Best-effort: returns `false` on unsupported OSes/kernels without failing.
pub fn set_tcp_notsent_lowat(stream: &tokio::net::TcpStream, bytes: u32) -> bool {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::fd::AsRawFd;
        #[cfg(target_os = "linux")]
        const OPT_TCP_NOTSENT_LOWAT: libc::c_int = 25;
        #[cfg(target_os = "macos")]
        const OPT_TCP_NOTSENT_LOWAT: libc::c_int = 0x201;

        let val: libc::c_uint = bytes;
        let rc = unsafe {
            libc::setsockopt(
                stream.as_raw_fd(),
                libc::IPPROTO_TCP,
                OPT_TCP_NOTSENT_LOWAT,
                (&val as *const libc::c_uint).cast::<libc::c_void>(),
                std::mem::size_of::<libc::c_uint>() as libc::socklen_t,
            )
        };
        rc == 0
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (stream, bytes);
        false
    }
}

/// Test-only readback of `TCP_NOTSENT_LOWAT` via `getsockopt` so socket
/// configuration tests assert actual kernel state rather than a proxy call.
#[cfg(test)]
pub fn tcp_notsent_lowat(stream: &tokio::net::TcpStream) -> Option<u32> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::fd::AsRawFd;
        #[cfg(target_os = "linux")]
        const OPT_TCP_NOTSENT_LOWAT: libc::c_int = 25;
        #[cfg(target_os = "macos")]
        const OPT_TCP_NOTSENT_LOWAT: libc::c_int = 0x201;

        let mut val: libc::c_uint = 0;
        let mut len = std::mem::size_of::<libc::c_uint>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::IPPROTO_TCP,
                OPT_TCP_NOTSENT_LOWAT,
                (&mut val as *mut libc::c_uint).cast::<libc::c_void>(),
                &mut len,
            )
        };
        if rc == 0 && (len as usize) >= std::mem::size_of::<libc::c_uint>() {
            Some(val)
        } else {
            None
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = stream;
        None
    }
}

/// Enable TCP keepalive (`SO_KEEPALIVE` + idle/interval/retry probes) on
/// non-loopback gateway sockets so power-loss or Core-switch half-open peers
/// are reaped in ~60 s instead of lingering 30–45 minutes without a FIN.
/// Best-effort: returns `false` on unsupported OSes/kernels without failing.
pub fn set_tcp_keepalive(
    stream: &tokio::net::TcpStream,
    idle_secs: u32,
    interval_secs: u32,
    retries: u32,
) -> bool {
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
    {
        use std::os::fd::AsRawFd;
        let fd = stream.as_raw_fd();
        let enable: libc::c_int = 1;
        let rc_ka = unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_KEEPALIVE,
                (&enable as *const libc::c_int).cast::<libc::c_void>(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if rc_ka != 0 {
            return false;
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        const OPT_TCP_KEEPIDLE: libc::c_int = libc::TCP_KEEPIDLE;
        #[cfg(target_os = "macos")]
        const OPT_TCP_KEEPIDLE: libc::c_int = libc::TCP_KEEPALIVE;

        let idle = idle_secs as libc::c_int;
        let intvl = interval_secs as libc::c_int;
        let cnt = retries as libc::c_int;
        let rc_idle = unsafe {
            libc::setsockopt(
                fd,
                libc::IPPROTO_TCP,
                OPT_TCP_KEEPIDLE,
                (&idle as *const libc::c_int).cast::<libc::c_void>(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        let rc_intvl = unsafe {
            libc::setsockopt(
                fd,
                libc::IPPROTO_TCP,
                libc::TCP_KEEPINTVL,
                (&intvl as *const libc::c_int).cast::<libc::c_void>(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        let rc_cnt = unsafe {
            libc::setsockopt(
                fd,
                libc::IPPROTO_TCP,
                libc::TCP_KEEPCNT,
                (&cnt as *const libc::c_int).cast::<libc::c_void>(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        rc_idle == 0 && rc_intvl == 0 && rc_cnt == 0
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
    {
        let _ = (stream, idle_secs, interval_secs, retries);
        false
    }
}

/// Kernel unsent-queue low-water mark (`24 KiB`) for non-loopback gateway
/// sockets (`TCP_NOTSENT_LOWAT`). Keeps bulk `Media` chunks in user space
/// instead of packing 200 KiB+ into kernel `SO_SNDBUF` ahead of `Voice` TTS
/// preemption (`#297`), while leaving `SO_SNDBUF` / BDP / LAN Hi-Fi untouched.
pub const GATEWAY_REMOTE_NOTSENT_LOWAT_BYTES: u32 = 24 * 1024;
/// TCP keepalive idle / interval / probe-count defaults for non-loopback
/// gateway sockets (`30s + 10s * 3 = 60s` dead-peer reap).
pub const GATEWAY_REMOTE_KEEPALIVE_IDLE_SECS: u32 = 30;
pub const GATEWAY_REMOTE_KEEPALIVE_INTERVAL_SECS: u32 = 10;
pub const GATEWAY_REMOTE_KEEPALIVE_RETRIES: u32 = 3;

/// Apply TCP tuning on an accepted gateway socket: `TCP_NODELAY` everywhere,
/// plus `TCP_NOTSENT_LOWAT` and `SO_KEEPALIVE` on non-loopback peers only.
pub fn configure_gateway_socket(
    stream: &tokio::net::TcpStream,
    peer_addr: Option<std::net::SocketAddr>,
) {
    if let Err(err) = stream.set_nodelay(true) {
        tracing::debug!(error = %err, "failed to enable TCP_NODELAY on gateway socket");
    }
    if peer_addr.is_some_and(|p| !is_loopback_ip(p.ip())) {
        if !set_tcp_notsent_lowat(stream, GATEWAY_REMOTE_NOTSENT_LOWAT_BYTES) {
            tracing::debug!("TCP_NOTSENT_LOWAT unsupported or declined on remote gateway socket");
        }
        if !set_tcp_keepalive(
            stream,
            GATEWAY_REMOTE_KEEPALIVE_IDLE_SECS,
            GATEWAY_REMOTE_KEEPALIVE_INTERVAL_SECS,
            GATEWAY_REMOTE_KEEPALIVE_RETRIES,
        ) {
            tracing::debug!("TCP keepalive unsupported or declined on remote gateway socket");
        }
    }
}

/// Test-only readback of `SO_KEEPALIVE`, idle, interval, and probe count via
/// `getsockopt` so gateway socket tests verify actual kernel state.
#[cfg(test)]
pub fn tcp_keepalive(stream: &tokio::net::TcpStream) -> Option<(bool, u32, u32, u32)> {
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
    {
        use std::os::fd::AsRawFd;
        let fd = stream.as_raw_fd();
        let get_opt = |level: libc::c_int, opt: libc::c_int| -> Option<libc::c_int> {
            let mut val: libc::c_int = 0;
            let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
            let rc = unsafe {
                libc::getsockopt(
                    fd,
                    level,
                    opt,
                    (&mut val as *mut libc::c_int).cast::<libc::c_void>(),
                    &mut len,
                )
            };
            if rc == 0 && (len as usize) >= std::mem::size_of::<libc::c_int>() {
                Some(val)
            } else {
                None
            }
        };
        #[cfg(any(target_os = "linux", target_os = "android"))]
        const OPT_TCP_KEEPIDLE: libc::c_int = libc::TCP_KEEPIDLE;
        #[cfg(target_os = "macos")]
        const OPT_TCP_KEEPIDLE: libc::c_int = libc::TCP_KEEPALIVE;

        let enabled = get_opt(libc::SOL_SOCKET, libc::SO_KEEPALIVE)? != 0;
        let idle = get_opt(libc::IPPROTO_TCP, OPT_TCP_KEEPIDLE)? as u32;
        let intvl = get_opt(libc::IPPROTO_TCP, libc::TCP_KEEPINTVL)? as u32;
        let cnt = get_opt(libc::IPPROTO_TCP, libc::TCP_KEEPCNT)? as u32;
        Some((enabled, idle, intvl, cnt))
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
    {
        let _ = stream;
        None
    }
}

/// True iff `ip` is a loopback address (`127.0.0.0/8`, `::1`, or IPv4-mapped
/// `::ffff:127.x.x.x`).
pub fn is_loopback_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_loopback(),
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

/// Detect whether `iptables -S INPUT` or `iptables -L INPUT -n` output
/// indicates a default `DROP` policy on the `INPUT` chain (e.g. Dot2 emOS).
pub fn input_policy_is_drop(iptables_output: &str) -> bool {
    iptables_output.lines().any(|line| {
        let trimmed = line.trim();
        trimmed == "-P INPUT DROP"
            || (trimmed.starts_with("Chain INPUT") && trimmed.contains("policy DROP"))
    })
}

#[cfg(target_os = "linux")]
fn resolve_iptables_bin() -> &'static str {
    for candidate in [
        "/system/bin/iptables",
        "/sbin/iptables",
        "/usr/sbin/iptables",
        "/bin/iptables",
    ] {
        if std::path::Path::new(candidate).is_file() {
            return candidate;
        }
    }
    "iptables"
}

#[cfg(target_os = "linux")]
fn read_iptables_input_policy(iptables: &str) -> Option<String> {
    let probes: [&[&str]; 2] = [&["-L", "INPUT", "-n"], &["-S", "INPUT"]];
    for args in probes {
        if let Ok(out) = std::process::Command::new(iptables).args(args).output() {
            if out.status.success() {
                return Some(String::from_utf8_lossy(&out.stdout).into_owned());
            }
        }
    }
    None
}

/// On Linux drop-by-default speaker firewalls (Dot2 emOS, running as root),
/// idempotently ensure `iptables` accepts private-LAN packets for the given
/// `(proto, port)` pairs (e.g. `("tcp", 8932)` and `("udp", 8933)`).
///
/// Safe no-op on non-Linux hosts, non-root processes (NAS Docker / dev), and
/// hosts whose `INPUT` chain policy is not `DROP`. Best-effort — never fatal.
pub fn ensure_speaker_lan_firewall_ports(ports: &[(&str, u16)]) {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = ports;
    }
    #[cfg(target_os = "linux")]
    {
        if ports.is_empty() {
            return;
        }
        // Only root on embedded speakers can/should touch iptables.
        if unsafe { libc::geteuid() } != 0 {
            return;
        }
        let iptables = resolve_iptables_bin();
        let Some(stdout) = read_iptables_input_policy(iptables) else {
            return;
        };
        if !input_policy_is_drop(&stdout) {
            return;
        }
        let mut opened = 0usize;
        for &(proto, port) in ports {
            if !matches!(proto, "tcp" | "udp") || port == 0 {
                continue;
            }
            let port_s = port.to_string();
            for &cidr in PRIVATE_LAN_CIDRS {
                let exists = std::process::Command::new(iptables)
                    .args([
                        "-C", "INPUT", "-p", proto, "--dport", &port_s, "-s", cidr, "-j", "ACCEPT",
                    ])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if exists {
                    continue;
                }
                match std::process::Command::new(iptables)
                    .args([
                        "-I", "INPUT", "-p", proto, "--dport", &port_s, "-s", cidr, "-j", "ACCEPT",
                    ])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                {
                    Ok(s) if s.success() => opened += 1,
                    Ok(s) => tracing::warn!(
                        proto,
                        port,
                        cidr,
                        code = ?s.code(),
                        "speaker firewall: iptables insert failed"
                    ),
                    Err(e) => tracing::warn!(
                        proto,
                        port,
                        cidr,
                        error = %e,
                        "speaker firewall: iptables exec failed"
                    ),
                }
            }
        }
        if opened > 0 {
            tracing::info!(
                opened,
                "speaker firewall: opened private-LAN iptables rules for multi-gateway/discovery"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // `run_sntp_sync_cycle_with` updates the process-global `CLOCK_SYNC_STATE`
    // (`clock_sync_snapshot()`). Serialize tests that invoke it so parallel
    // `cargo test` runs remain deterministic without altering snapshot semantics.
    static CLOCK_SYNC_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[test]
    fn input_policy_is_drop_recognizes_both_iptables_formats() {
        assert!(input_policy_is_drop(
            "Chain INPUT (policy DROP)\ntarget prot opt source destination\n"
        ));
        assert!(!input_policy_is_drop(
            "Chain INPUT (policy ACCEPT)\ntarget prot opt source destination\n"
        ));
        assert!(input_policy_is_drop("-P INPUT DROP\n-A INPUT -j ACCEPT\n"));
        assert!(!input_policy_is_drop("-P INPUT ACCEPT\n"));
        assert!(!PRIVATE_LAN_CIDRS.contains(&"0.0.0.0/0"));
    }

    #[test]
    fn is_private_lan_ip_matches_rfc1918_and_tailscale_only() {
        for ok in [
            "10.0.0.1",
            "10.255.255.254",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.0.1",
            "192.168.1.100",
            "100.64.0.1",
            "100.127.255.254",
            "::ffff:192.168.1.50",
            "::ffff:100.64.10.20",
        ] {
            let ip: std::net::IpAddr = ok.parse().unwrap();
            assert!(is_private_lan_ip(ip), "{ok} should be private LAN");
        }
        for vpn in [
            "100.64.0.1",
            "100.100.100.100",
            "100.127.255.254",
            "::ffff:100.64.10.20",
        ] {
            assert!(
                is_cgnat_vpn_ip(vpn.parse().unwrap()),
                "{vpn} should be CGNAT VPN"
            );
        }
        for non_vpn in [
            "127.0.0.1",
            "192.168.1.100",
            "10.0.0.1",
            "172.16.0.1",
            "100.63.255.255",
            "100.128.0.1",
        ] {
            assert!(
                !is_cgnat_vpn_ip(non_vpn.parse().unwrap()),
                "{non_vpn} must NOT be CGNAT VPN"
            );
        }
        for bad in [
            "127.0.0.1",
            "::1",
            "0.0.0.0",
            "8.8.8.8",
            "1.1.1.1",
            "203.0.113.5",
            "172.15.255.255",
            "172.32.0.1",
            "100.63.255.255",
            "100.128.0.1",
            "169.254.1.1",
            "224.0.0.1",
            "ff02::1",
            "::ffff:8.8.8.8",
            "2001:db8::1",
        ] {
            let ip: std::net::IpAddr = bad.parse().unwrap();
            assert!(!is_private_lan_ip(ip), "{bad} must NOT be private LAN");
        }
    }

    #[test]
    fn is_ipv6_ula_and_loopback_ip_classify_addresses_accurately() {
        for ula in ["fc00::1", "fd12:3456:789a::1", "fdff:ffff::ffff"] {
            assert!(is_ipv6_ula(ula.parse().unwrap()), "{ula} should be ULA");
        }
        for non_ula in [
            "::1",
            "fe80::1",
            "2001:db8::1",
            "fbff::1",
            "fe00::1",
            "192.168.1.1",
        ] {
            assert!(
                !is_ipv6_ula(non_ula.parse().unwrap()),
                "{non_ula} must NOT be ULA"
            );
        }
        for lb in ["127.0.0.1", "127.0.1.1", "::1", "::ffff:127.0.0.1"] {
            assert!(
                is_loopback_ip(lb.parse().unwrap()),
                "{lb} should be loopback"
            );
        }
        for non_lb in [
            "192.168.1.1",
            "203.0.113.9",
            "::ffff:192.168.1.1",
            "fc00::1",
        ] {
            assert!(
                !is_loopback_ip(non_lb.parse().unwrap()),
                "{non_lb} must NOT be loopback"
            );
        }
    }

    #[test]
    fn parses_rfc7231_dates() {
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784111777)
        );
        assert_eq!(
            parse_http_date("Sat, 08 Nov 2026 01:27:26 GMT"),
            Some(1_794_101_246)
        );
        assert_eq!(parse_http_date("garbage"), None);
    }

    #[test]
    fn bootstrap_threshold_matches_2025() {
        assert!(clock_needs_bootstrap(
            UNIX_EPOCH + Duration::from_secs(1_262_304_400)
        )); // 2010-01-01
        let sane = SystemTime::now();
        // Only a genuinely-past clock triggers; "now" on any build machine is 2026+.
        assert!(!clock_needs_bootstrap(sane));
    }

    #[test]
    fn clock_bootstrap_rejects_out_of_window_timestamps() {
        assert!(is_sane_bootstrap_time(MIN_SANE_UNIX_SECS));
        assert!(is_sane_bootstrap_time(1_794_101_246));
        assert!(is_sane_bootstrap_time(MAX_SANE_UNIX_SECS));
        assert!(!is_sane_bootstrap_time(MIN_SANE_UNIX_SECS - 1));
        assert!(!is_sane_bootstrap_time(0));
        assert!(!is_sane_bootstrap_time(-1));
        assert!(!is_sane_bootstrap_time(MAX_SANE_UNIX_SECS + 1));

        let err_low = set_system_clock(MIN_SANE_UNIX_SECS - 1).unwrap_err();
        assert!(err_low.contains("outside sane window"), "{err_low}");
        let err_high = set_system_clock(MAX_SANE_UNIX_SECS + 1).unwrap_err();
        assert!(err_high.contains("outside sane window"), "{err_high}");
    }

    // Minimal one-shot HTTP server speaking the AliDNS /resolve JSON shape,
    // so the resolver's wire format is pinned by a test (not just by prod).
    async fn mock_doh(payload: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let body = payload.as_bytes();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.write_all(body).await.unwrap();
        });
        format!("http://{addr}/resolve")
    }

    #[tokio::test]
    async fn doh_resolver_parses_a_records() {
        let url = mock_doh(
            r#"{"Status":0,"Answer":[{"name":"x.test.","type":1,"TTL":60,"data":"192.0.2.10"},{"name":"x.test.","type":5,"data":"skip-cname"}]}"#,
        )
        .await;
        let resolver = DohResolver {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
            base_url: url,
            cache: std::sync::Arc::new(Mutex::new(HashMap::new())),
        };
        use reqwest::dns::Resolve as _;
        let name: reqwest::dns::Name = "x.test".parse().unwrap();
        let addrs: Vec<SocketAddr> = resolver.resolve(name).await.unwrap().collect();
        assert_eq!(addrs, vec!["192.0.2.10:0".parse().unwrap()]);
    }

    #[test]
    fn ntp_sync_policy_respects_explicit_flag_and_bootstrap_default() {
        assert!(!ntp_sync_enabled_from(None, None));
        assert!(!ntp_sync_enabled_from(None, Some("0")));
        assert!(ntp_sync_enabled_from(None, Some("1")));
        assert!(ntp_sync_enabled_from(Some("1"), Some("0")));
        assert!(ntp_sync_enabled_from(Some("true"), None));
        assert!(!ntp_sync_enabled_from(Some("0"), Some("1")));
        assert!(!ntp_sync_enabled_from(Some("false"), Some("1")));
    }

    #[test]
    fn sntp_packet_roundtrip_math_and_rejection_guards() {
        // Client clock is 400 ms behind server; 40 ms symmetric network RTT.
        let t1_us: i64 = 1_796_560_000_000_000;
        let t2_us: i64 = t1_us + 420_000; // +400 ms skew + 20 ms one-way
        let t3_us: i64 = t2_us + 2_000; // 2 ms server processing
        let t4_us: i64 = t1_us + 42_000; // 40 ms RTT + 2 ms processing

        let (t1_sec, t1_frac) = unix_us_to_ntp_ts(t1_us).unwrap();
        let (t2_sec, t2_frac) = unix_us_to_ntp_ts(t2_us).unwrap();
        let (t3_sec, t3_frac) = unix_us_to_ntp_ts(t3_us).unwrap();

        let req = build_sntp_request(t1_sec, t1_frac);
        assert_eq!(req[0], 0x23);
        assert_eq!(&req[40..44], &t1_sec.to_be_bytes());
        assert_eq!(&req[44..48], &t1_frac.to_be_bytes());

        let mut reply = [0u8; 48];
        reply[0] = 0x24; // LI=0, VN=4, Mode=4 (server)
        reply[1] = 2; // Stratum 2
        reply[24..28].copy_from_slice(&t1_sec.to_be_bytes());
        reply[28..32].copy_from_slice(&t1_frac.to_be_bytes());
        reply[32..36].copy_from_slice(&t2_sec.to_be_bytes());
        reply[36..40].copy_from_slice(&t2_frac.to_be_bytes());
        reply[40..44].copy_from_slice(&t3_sec.to_be_bytes());
        reply[44..48].copy_from_slice(&t3_frac.to_be_bytes());

        let sample = parse_sntp_reply(&reply, t1_sec, t1_frac, t1_us, t4_us).unwrap();
        assert_eq!(sample.stratum, 2);
        assert!((sample.offset_us - 400_000).abs() <= 5, "{sample:?}");
        assert!((sample.delay_us - 40_000).abs() <= 5, "{sample:?}");

        // Reject short packet, wrong mode, LI=3, stratum 0/16, tx_sec=0,
        // spoofed originate, negative/excessive delay, and out-of-window time.
        assert!(parse_sntp_reply(&reply[..12], t1_sec, t1_frac, t1_us, t4_us).is_err());

        let mut bad = reply;
        bad[0] = 0x23; // mode 3 instead of 4
        assert!(parse_sntp_reply(&bad, t1_sec, t1_frac, t1_us, t4_us).is_err());

        let mut bad = reply;
        bad[0] = 0xE4; // LI=3 unsynchronized
        assert!(parse_sntp_reply(&bad, t1_sec, t1_frac, t1_us, t4_us).is_err());

        for bad_stratum in [0u8, 16u8] {
            let mut bad = reply;
            bad[1] = bad_stratum;
            assert!(parse_sntp_reply(&bad, t1_sec, t1_frac, t1_us, t4_us).is_err());
        }

        let mut bad = reply;
        bad[40..44].copy_from_slice(&0u32.to_be_bytes()); // tx_sec == 0
        assert!(parse_sntp_reply(&bad, t1_sec, t1_frac, t1_us, t4_us).is_err());

        let mut bad = reply;
        bad[27] ^= 1; // spoofed originate timestamp
        assert!(parse_sntp_reply(&bad, t1_sec, t1_frac, t1_us, t4_us).is_err());

        // Excessive delay (>1 s) and negative delay (<0)
        assert!(parse_sntp_reply(&reply, t1_sec, t1_frac, t1_us, t1_us + 2_000_000).is_err());
        assert!(parse_sntp_reply(&reply, t1_sec, t1_frac, t1_us, t1_us - 50_000).is_err());

        // Out-of-window target timestamps (< 2025 and > 2036)
        for bad_unix_secs in [MIN_SANE_UNIX_SECS - 10, MAX_SANE_UNIX_SECS + 10] {
            let bad_us = bad_unix_secs * 1_000_000;
            let (bs, bf) = unix_us_to_ntp_ts(bad_us).unwrap();
            let mut bad = reply;
            bad[32..36].copy_from_slice(&bs.to_be_bytes());
            bad[36..40].copy_from_slice(&bf.to_be_bytes());
            bad[40..44].copy_from_slice(&bs.to_be_bytes());
            bad[44..48].copy_from_slice(&bf.to_be_bytes());
            assert!(parse_sntp_reply(&bad, t1_sec, t1_frac, t1_us, t4_us).is_err());
        }
    }

    async fn spawn_mock_sntp_server(offsets_us: Vec<i64>) -> SocketAddr {
        let srv = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = srv.local_addr().unwrap();
        tokio::spawn(async move {
            let mut req = [0u8; 64];
            for off in offsets_us {
                let Ok((n, peer)) = srv.recv_from(&mut req).await else {
                    break;
                };
                if n < 48 {
                    continue;
                }
                let now_srv_us = system_unix_us() + off;
                let (s_sec, s_frac) = unix_us_to_ntp_ts(now_srv_us).unwrap();
                let mut resp = [0u8; 48];
                resp[0] = 0x24; // LI=0, VN=4, Mode=4
                resp[1] = 2; // Stratum 2
                resp[24..32].copy_from_slice(&req[40..48]);
                resp[32..36].copy_from_slice(&s_sec.to_be_bytes());
                resp[36..40].copy_from_slice(&s_frac.to_be_bytes());
                resp[40..44].copy_from_slice(&s_sec.to_be_bytes());
                resp[44..48].copy_from_slice(&s_frac.to_be_bytes());
                let _ = srv.send_to(&resp, peer).await;
            }
        });
        addr
    }

    #[tokio::test]
    async fn sntp_query_against_real_loopback_udp_server() {
        let simulated_offset_us: i64 = 350_000;
        let addr = spawn_mock_sntp_server(vec![simulated_offset_us]).await;

        let sample = query_sntp_addr(addr, Duration::from_secs(2)).await.unwrap();
        assert_eq!(sample.stratum, 2);
        assert!(
            (sample.offset_us - simulated_offset_us).abs() < 50_000,
            "expected ~+350 ms offset, got {sample:?}"
        );
        assert!(
            sample.delay_us < 100_000,
            "loopback delay too large: {sample:?}"
        );
    }

    #[tokio::test]
    async fn sntp_cycle_state_machine_aligned_slew_step_inconsistent_and_eperm() {
        let _clock_sync_guard = CLOCK_SYNC_TEST_LOCK.lock().await;
        // 1) Aligned (< 25 ms): no clock adjust call, snapshot action == "aligned".
        let addr_aligned = spawn_mock_sntp_server(vec![5_000]).await;
        let mut calls = Vec::new();
        let out =
            run_sntp_sync_cycle_with(&[addr_aligned.to_string()], None, Duration::ZERO, |adj| {
                calls.push(adj);
                Ok(())
            })
            .await;
        assert_eq!(
            out,
            SntpCycleOutcome {
                ok: true,
                disable: false
            }
        );
        assert!(calls.is_empty());
        let snap = clock_sync_snapshot().unwrap();
        assert_eq!(snap.action, "aligned");
        assert!(snap.enabled);

        // 2) Moderate offset (+300 ms and -300 ms): slews via adjtime, never steps.
        for sim_off in [300_000i64, -300_000i64] {
            let addr_slew = spawn_mock_sntp_server(vec![sim_off]).await;
            let mut slew_calls = Vec::new();
            let out =
                run_sntp_sync_cycle_with(&[addr_slew.to_string()], None, Duration::ZERO, |adj| {
                    slew_calls.push(adj);
                    Ok(())
                })
                .await;
            assert_eq!(
                out,
                SntpCycleOutcome {
                    ok: true,
                    disable: false
                }
            );
            assert_eq!(slew_calls.len(), 1);
            assert!(matches!(slew_calls[0], ClockAdjust::Slew(v) if (v - sim_off).abs() < 50_000));
            assert_eq!(clock_sync_snapshot().unwrap().action, "slewed");
        }

        // 3) Large offset (> 500 ms) with consistent 2nd sample: steps once.
        let addr_step = spawn_mock_sntp_server(vec![1_800_000, 1_820_000]).await;
        let mut step_calls = Vec::new();
        let out = run_sntp_sync_cycle_with(&[addr_step.to_string()], None, Duration::ZERO, |adj| {
            step_calls.push(adj);
            Ok(())
        })
        .await;
        assert_eq!(
            out,
            SntpCycleOutcome {
                ok: true,
                disable: false
            }
        );
        assert_eq!(step_calls.len(), 1);
        assert!(matches!(step_calls[0], ClockAdjust::Step(_)));
        assert_eq!(clock_sync_snapshot().unwrap().action, "stepped");

        // 4) Large offset with inconsistent 2nd sample (> 200 ms delta): refuses to step.
        let addr_bad = spawn_mock_sntp_server(vec![1_800_000, 1_200_000]).await;
        let mut bad_calls = Vec::new();
        let out = run_sntp_sync_cycle_with(&[addr_bad.to_string()], None, Duration::ZERO, |adj| {
            bad_calls.push(adj);
            Ok(())
        })
        .await;
        assert_eq!(
            out,
            SntpCycleOutcome {
                ok: false,
                disable: false
            }
        );
        assert!(
            bad_calls.is_empty(),
            "inconsistent 2nd sample must not step"
        );
        assert_eq!(clock_sync_snapshot().unwrap().action, "failed");

        // 5) PermissionDenied (EPERM): disables periodic sync cleanly.
        let addr_eperm = spawn_mock_sntp_server(vec![250_000]).await;
        let out = run_sntp_sync_cycle_with(&[addr_eperm.to_string()], None, Duration::ZERO, |_| {
            Err(ClockApplyError::PermissionDenied)
        })
        .await;
        assert_eq!(
            out,
            SntpCycleOutcome {
                ok: false,
                disable: true
            }
        );
        let snap = clock_sync_snapshot().unwrap();
        assert_eq!(snap.action, "eperm_disabled");
        assert!(!snap.enabled);

        // 6) Multi-server failover when DoH lookup fails: falls through to direct IP peer.
        let bad_doh = DohResolver {
            http: reqwest::Client::builder()
                .timeout(Duration::from_millis(200))
                .build()
                .unwrap(),
            base_url: "http://127.0.0.1:1/resolve".into(),
            cache: std::sync::Arc::new(Mutex::new(HashMap::new())),
        };
        let addr_fallback = spawn_mock_sntp_server(vec![10_000]).await;
        let out = run_sntp_sync_cycle_with(
            &["unreachable.ntp.invalid".into(), addr_fallback.to_string()],
            Some(&bad_doh),
            Duration::ZERO,
            |_| Ok(()),
        )
        .await;
        assert_eq!(
            out,
            SntpCycleOutcome {
                ok: true,
                disable: false
            }
        );
        assert_eq!(clock_sync_snapshot().unwrap().action, "aligned");
    }

    #[tokio::test]
    async fn sntp_resolves_hostname_via_doh_without_system_dns() {
        let url = mock_doh(
            r#"{"Status":0,"Answer":[{"name":"ntp.test.","type":1,"TTL":60,"data":"203.107.6.88"}]}"#,
        )
        .await;
        let doh = DohResolver {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
            base_url: url,
            cache: std::sync::Arc::new(Mutex::new(HashMap::new())),
        };
        let addrs = resolve_ntp_addrs("ntp.test", Some(&doh)).await;
        assert_eq!(addrs, vec!["203.107.6.88:123".parse().unwrap()]);

        let direct = resolve_ntp_addrs("119.29.26.206", Some(&doh)).await;
        assert_eq!(direct, vec!["119.29.26.206:123".parse().unwrap()]);
    }

    #[test]
    fn sntp_offline_exponential_backoff_bounds_and_resets() {
        let mut fails = 0usize;
        assert_eq!(next_sntp_wait_secs(false, &mut fails, 1_800), 120);
        assert_eq!(next_sntp_wait_secs(false, &mut fails, 1_800), 300);
        assert_eq!(next_sntp_wait_secs(false, &mut fails, 1_800), 900);
        assert_eq!(next_sntp_wait_secs(false, &mut fails, 1_800), 1_800);
        assert_eq!(next_sntp_wait_secs(false, &mut fails, 1_800), 1_800);
        assert_eq!(fails, 5);
        assert_eq!(next_sntp_wait_secs(true, &mut fails, 1_800), 1_800);
        assert_eq!(fails, 0);
        assert_eq!(next_sntp_wait_secs(false, &mut fails, 1_800), 120);
    }

    #[tokio::test]
    async fn sntp_large_step_prefers_second_configured_server_for_confirmation() {
        let _clock_sync_guard = CLOCK_SYNC_TEST_LOCK.lock().await;
        // Consistent pair across srv1 -> srv2: each only answers once, proving
        // confirmation went to srv2 rather than re-querying srv1.
        let srv1 = spawn_mock_sntp_server(vec![1_800_000]).await;
        let srv2 = spawn_mock_sntp_server(vec![1_820_000]).await;
        let mut step_calls = Vec::new();
        let out = run_sntp_sync_cycle_with(
            &[srv1.to_string(), srv2.to_string()],
            None,
            Duration::ZERO,
            |adj| {
                step_calls.push(adj);
                Ok(())
            },
        )
        .await;
        assert_eq!(
            out,
            SntpCycleOutcome {
                ok: true,
                disable: false
            }
        );
        assert_eq!(step_calls.len(), 1);
        assert!(matches!(step_calls[0], ClockAdjust::Step(_)));

        // Disagreement between srv1 (+1800ms) and srv2 (0ms) must refuse to step.
        let bad1 = spawn_mock_sntp_server(vec![1_800_000]).await;
        let bad2 = spawn_mock_sntp_server(vec![0]).await;
        let mut bad_calls = Vec::new();
        let out = run_sntp_sync_cycle_with(
            &[bad1.to_string(), bad2.to_string()],
            None,
            Duration::ZERO,
            |adj| {
                bad_calls.push(adj);
                Ok(())
            },
        )
        .await;
        assert_eq!(
            out,
            SntpCycleOutcome {
                ok: false,
                disable: false
            }
        );
        assert!(bad_calls.is_empty());
    }
}
