//! SSDP (UDP 239.255.255.250:1900) responder and announcement emitter.
//!
//! Uses `SO_REUSEADDR` (and `SO_REUSEPORT` on Unix) so co-hosted UPnP/DLNA
//! services (Home Assistant, Music Assistant, Jellyfin, Plex) can share port
//! 1900 without failing startup. If the host blocks multicast/port 1900, the
//! failure is recorded honestly in runtime status while HTTP UPnP stays usable.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;

use crate::api::AppState;

pub const SSDP_MULTICAST_V4: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
pub const SSDP_PORT: u16 = 1900;
pub const SSDP_CACHE_MAX_AGE_SECS: u32 = 1800;
/// Periodic `ssdp:alive` refresh base interval (60s keeps domestic mobile
/// controllers and Music Assistant freshly synced after LAN/Wi-Fi roams).
pub const SSDP_NOTIFY_REFRESH_SECS: u64 = 60;
/// Upper bound on random jitter added to each periodic `ssdp:alive` refresh.
pub const SSDP_NOTIFY_JITTER_MAX_MS: u64 = 5_000;
/// Spacing between the two startup/join `ssdp:alive` notify bursts.
pub const SSDP_DOUBLE_NOTIFY_DELAY: Duration = Duration::from_millis(100);
const SERVER_HEADER: &str = "HomeMate/1.0 UPnP/1.0 HomeMate-DLNA/1.0";

pub const NT_ROOT: &str = "upnp:rootdevice";
pub const NT_MEDIA_RENDERER: &str = "urn:schemas-upnp-org:device:MediaRenderer:1";
pub const NT_AV_TRANSPORT: &str = "urn:schemas-upnp-org:service:AVTransport:1";
pub const NT_RENDERING_CONTROL: &str = "urn:schemas-upnp-org:service:RenderingControl:1";
pub const NT_CONNECTION_MANAGER: &str = "urn:schemas-upnp-org:service:ConnectionManager:1";

/// Bind a UDP socket to `0.0.0.0:1900` with `SO_REUSEADDR` + `SO_REUSEPORT`
/// and join the SSDP multicast group `239.255.255.250`.
pub fn bind_ssdp_socket(port: u16) -> std::io::Result<UdpSocket> {
    let std_sock = bind_reusable_udp_v4(port)?;
    std_sock.set_nonblocking(true)?;
    let _ = std_sock.join_multicast_v4(&SSDP_MULTICAST_V4, &Ipv4Addr::UNSPECIFIED);
    let _ = std_sock.set_multicast_loop_v4(true);
    let _ = std_sock.set_multicast_ttl_v4(4);
    UdpSocket::from_std(std_sock)
}

#[cfg(unix)]
fn bind_reusable_udp_v4(port: u16) -> std::io::Result<std::net::UdpSocket> {
    use std::os::fd::FromRawFd;
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let one: libc::c_int = 1;
        let _ = libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_REUSEADDR,
            (&one as *const libc::c_int).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
        #[cfg(any(
            target_os = "macos",
            target_os = "linux",
            target_os = "android",
            target_os = "freebsd"
        ))]
        {
            let _ = libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_REUSEPORT,
                (&one as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
        let mut addr: libc::sockaddr_in = std::mem::zeroed();
        addr.sin_family = libc::AF_INET as libc::sa_family_t;
        addr.sin_port = port.to_be();
        addr.sin_addr = libc::in_addr { s_addr: 0 };
        let rc = libc::bind(
            fd,
            (&addr as *const libc::sockaddr_in).cast(),
            std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
        );
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        Ok(std::net::UdpSocket::from_raw_fd(fd))
    }
}

#[cfg(not(unix))]
fn bind_reusable_udp_v4(port: u16) -> std::io::Result<std::net::UdpSocket> {
    std::net::UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port))
}

/// Determine the best local IPv4 address to advertise toward `peer` (or LAN default).
pub fn resolve_advertise_ipv4(peer: Option<IpAddr>, bind_ip: IpAddr) -> Ipv4Addr {
    if let IpAddr::V4(v4) = bind_ip {
        if !v4.is_unspecified() {
            return v4;
        }
    }
    if let Some(IpAddr::V4(peer_v4)) = peer {
        if peer_v4.is_loopback() {
            return Ipv4Addr::LOCALHOST;
        }
        if let Some(local) = routed_local_ipv4(peer_v4) {
            return local;
        }
    }
    for target in [
        Ipv4Addr::new(192, 168, 1, 1),
        Ipv4Addr::new(10, 0, 0, 1),
        Ipv4Addr::new(1, 1, 1, 1),
    ] {
        if let Some(local) = routed_local_ipv4(target) {
            if !local.is_loopback() && !local.is_unspecified() {
                return local;
            }
        }
    }
    Ipv4Addr::LOCALHOST
}

fn routed_local_ipv4(target: Ipv4Addr) -> Option<Ipv4Addr> {
    let sock = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    sock.connect((target, 80)).ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// Parse an incoming SSDP `M-SEARCH` packet and return its `ST` target if valid.
pub fn parse_msearch_st(packet: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(packet).ok()?;
    let mut lines = text.lines();
    let first = lines.next()?.trim();
    if !first.starts_with("M-SEARCH ") {
        return None;
    }
    let mut has_man = false;
    let mut st = None;
    for line in lines {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.eq_ignore_ascii_case("MAN") && val.contains("ssdp:discover") {
            has_man = true;
        } else if key.eq_ignore_ascii_case("ST") {
            st = Some(val.to_string());
        }
    }
    if has_man {
        st
    } else {
        None
    }
}

/// Return the list of `(ST, USN)` pairs that match an incoming `M-SEARCH` `ST`.
pub fn matching_targets(st: &str, udn: &str) -> Vec<(String, String)> {
    let uuid_nt = format!("uuid:{udn}");
    let all = vec![
        (NT_ROOT.to_string(), format!("{uuid_nt}::{NT_ROOT}")),
        (uuid_nt.clone(), uuid_nt.clone()),
        (
            NT_MEDIA_RENDERER.to_string(),
            format!("{uuid_nt}::{NT_MEDIA_RENDERER}"),
        ),
        (
            NT_AV_TRANSPORT.to_string(),
            format!("{uuid_nt}::{NT_AV_TRANSPORT}"),
        ),
        (
            NT_RENDERING_CONTROL.to_string(),
            format!("{uuid_nt}::{NT_RENDERING_CONTROL}"),
        ),
        (
            NT_CONNECTION_MANAGER.to_string(),
            format!("{uuid_nt}::{NT_CONNECTION_MANAGER}"),
        ),
    ];
    if st.eq_ignore_ascii_case("ssdp:all") {
        return all;
    }
    all.into_iter()
        .filter(|(nt, _)| nt.eq_ignore_ascii_case(st))
        .collect()
}

pub fn format_msearch_response(location: &str, st: &str, usn: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\n\
         CACHE-CONTROL: max-age={SSDP_CACHE_MAX_AGE_SECS}\r\n\
         EXT:\r\n\
         LOCATION: {location}\r\n\
         SERVER: {SERVER_HEADER}\r\n\
         ST: {st}\r\n\
         USN: {usn}\r\n\
         BOOTID.UPNP.ORG: 1\r\n\
         CONFIGID.UPNP.ORG: 1\r\n\r\n"
    )
}

pub fn format_notify_alive(location: &str, nt: &str, usn: &str) -> String {
    format!(
        "NOTIFY * HTTP/1.1\r\n\
         HOST: {SSDP_MULTICAST_V4}:{SSDP_PORT}\r\n\
         CACHE-CONTROL: max-age={SSDP_CACHE_MAX_AGE_SECS}\r\n\
         LOCATION: {location}\r\n\
         NT: {nt}\r\n\
         NTS: ssdp:alive\r\n\
         SERVER: {SERVER_HEADER}\r\n\
         USN: {usn}\r\n\
         BOOTID.UPNP.ORG: 1\r\n\
         CONFIGID.UPNP.ORG: 1\r\n\r\n"
    )
}

pub fn format_notify_byebye(nt: &str, usn: &str) -> String {
    format!(
        "NOTIFY * HTTP/1.1\r\n\
         HOST: {SSDP_MULTICAST_V4}:{SSDP_PORT}\r\n\
         NT: {nt}\r\n\
         NTS: ssdp:byebye\r\n\
         USN: {usn}\r\n\
         BOOTID.UPNP.ORG: 1\r\n\
         CONFIGID.UPNP.ORG: 1\r\n\r\n"
    )
}

/// Compute the next periodic `ssdp:alive` refresh interval with bounded jitter
/// in `[SSDP_NOTIFY_REFRESH_SECS, SSDP_NOTIFY_REFRESH_SECS + SSDP_NOTIFY_JITTER_MAX_MS]`.
pub fn next_notify_interval() -> Duration {
    let mut raw = [0u8; 8];
    let jitter_ms = if getrandom::getrandom(&mut raw).is_ok() {
        u64::from_le_bytes(raw) % (SSDP_NOTIFY_JITTER_MAX_MS + 1)
    } else {
        0
    };
    Duration::from_secs(SSDP_NOTIFY_REFRESH_SECS) + Duration::from_millis(jitter_ms)
}

pub async fn send_alive_for_device_to(
    socket: &UdpSocket,
    dest: SocketAddr,
    bind_ip: IpAddr,
    http_port: u16,
    device_id: &str,
    udn: &str,
) {
    let ip = resolve_advertise_ipv4(None, bind_ip);
    let location = super::device_description_url(ip, http_port, device_id);
    for (nt, usn) in matching_targets("ssdp:all", udn) {
        let msg = format_notify_alive(&location, &nt, &usn);
        let _ = socket.send_to(msg.as_bytes(), dest).await;
    }
}

pub async fn send_alive_for_device(
    socket: &UdpSocket,
    bind_ip: IpAddr,
    http_port: u16,
    device_id: &str,
    udn: &str,
) {
    let dest = SocketAddr::V4(SocketAddrV4::new(SSDP_MULTICAST_V4, SSDP_PORT));
    send_alive_for_device_to(socket, dest, bind_ip, http_port, device_id, udn).await;
}

/// Emit two `ssdp:alive` notify bursts spaced by [`SSDP_DOUBLE_NOTIFY_DELAY`]
/// (100 ms) to tolerate single UDP multicast drops on startup or device join.
#[cfg(test)]
pub async fn send_alive_double_burst_to(
    socket: &UdpSocket,
    dest: SocketAddr,
    bind_ip: IpAddr,
    http_port: u16,
    device_id: &str,
    udn: &str,
) {
    send_alive_for_device_to(socket, dest, bind_ip, http_port, device_id, udn).await;
    tokio::time::sleep(SSDP_DOUBLE_NOTIFY_DELAY).await;
    send_alive_for_device_to(socket, dest, bind_ip, http_port, device_id, udn).await;
}

pub async fn send_byebye_for_device_to(socket: &UdpSocket, dest: SocketAddr, udn: &str) {
    for (nt, usn) in matching_targets("ssdp:all", udn) {
        let msg = format_notify_byebye(&nt, &usn);
        let _ = socket.send_to(msg.as_bytes(), dest).await;
    }
}

pub async fn send_byebye_for_device(socket: &UdpSocket, udn: &str) {
    let dest = SocketAddr::V4(SocketAddrV4::new(SSDP_MULTICAST_V4, SSDP_PORT));
    send_byebye_for_device_to(socket, dest, udn).await;
}

fn queue_second_burst(
    pending: &mut Vec<(String, String)>,
    deadline: &mut Option<tokio::time::Instant>,
    device_id: String,
    udn: String,
) {
    if !pending.iter().any(|(id, _)| id == &device_id) {
        pending.push((device_id, udn));
    }
    *deadline = Some(tokio::time::Instant::now() + SSDP_DOUBLE_NOTIFY_DELAY);
}

/// Spawn the SSDP UDP listener and periodic `ssdp:alive` announcer.
pub fn spawn_ssdp_loop(
    state: Arc<AppState>,
    bind: SocketAddr,
    ssdp_port: u16,
    reconcile_rx: tokio::sync::mpsc::Receiver<super::SsdpCommand>,
) {
    let notify_dest = SocketAddr::V4(SocketAddrV4::new(SSDP_MULTICAST_V4, SSDP_PORT));
    spawn_ssdp_loop_with_notify_dest(state, bind, ssdp_port, notify_dest, reconcile_rx);
}

pub(crate) fn spawn_ssdp_loop_with_notify_dest(
    state: Arc<AppState>,
    bind: SocketAddr,
    ssdp_port: u16,
    notify_dest: SocketAddr,
    mut reconcile_rx: tokio::sync::mpsc::Receiver<super::SsdpCommand>,
) {
    tokio::spawn(async move {
        let socket = match bind_ssdp_socket(ssdp_port) {
            Ok(s) => {
                state.dlna.set_ssdp_status(true, None);
                tracing::info!(
                    port = ssdp_port,
                    http_port = bind.port(),
                    "dlna: SSDP multicast listener bound (dormant until enabled)"
                );
                Arc::new(s)
            }
            Err(e) => {
                let msg = format!("UDP {ssdp_port} bind failed: {e}");
                state.dlna.set_ssdp_status(false, Some(msg.clone()));
                tracing::warn!("dlna: {msg} (HTTP UPnP endpoints still available when enabled)");
                return;
            }
        };

        let mut buf = [0u8; 4096];
        let refresh_sleep = tokio::time::sleep(next_notify_interval());
        tokio::pin!(refresh_sleep);
        let mut was_enabled = false;
        let mut second_burst_due: Option<tokio::time::Instant> = None;
        let mut second_burst_devices: Vec<(String, String)> = Vec::new();

        loop {
            tokio::select! {
                recv = socket.recv_from(&mut buf) => {
                    let Ok((len, peer)) = recv else {
                        continue;
                    };
                    if !state.config.dlna().map(|c| c.enabled).unwrap_or(false) {
                        continue;
                    }
                    if !crate::net::is_loopback_ip(peer.ip())
                        && !crate::net::is_private_lan_ip(peer.ip())
                        && !crate::net::is_ipv6_ula(peer.ip())
                    {
                        continue;
                    }
                    let Some(st) = parse_msearch_st(&buf[..len]) else {
                        continue;
                    };
                    let ip = resolve_advertise_ipv4(Some(peer.ip()), bind.ip());
                    for dev in state.dlna.online_renderers(&state) {
                        let location = super::device_description_url(ip, bind.port(), &dev.device_id);
                        for (resp_st, usn) in matching_targets(&st, &dev.udn) {
                            let pkt = format_msearch_response(&location, &resp_st, &usn);
                            let _ = socket.send_to(pkt.as_bytes(), peer).await;
                        }
                    }
                }
                cmd = reconcile_rx.recv() => {
                    let Some(cmd) = cmd else { break };
                    match cmd {
                        super::SsdpCommand::ReconcileEnabled => {
                            let enabled = state.config.dlna().map(|c| c.enabled).unwrap_or(false);
                            if enabled {
                                for dev in state.dlna.online_renderers(&state) {
                                    send_alive_for_device_to(
                                        &socket,
                                        notify_dest,
                                        bind.ip(),
                                        bind.port(),
                                        &dev.device_id,
                                        &dev.udn,
                                    )
                                    .await;
                                    queue_second_burst(
                                        &mut second_burst_devices,
                                        &mut second_burst_due,
                                        dev.device_id,
                                        dev.udn,
                                    );
                                }
                            } else {
                                second_burst_devices.clear();
                                second_burst_due = None;
                                if was_enabled {
                                    for dev in state.dlna.known_renderers_for_byebye(&state) {
                                        send_byebye_for_device_to(&socket, notify_dest, &dev.udn).await;
                                    }
                                }
                            }
                            was_enabled = enabled;
                        }
                        super::SsdpCommand::DeviceJoined(device_id) => {
                            if state.config.dlna().map(|c| c.enabled).unwrap_or(false) {
                                let udn = super::derive_device_udn(&device_id);
                                send_alive_for_device_to(
                                    &socket,
                                    notify_dest,
                                    bind.ip(),
                                    bind.port(),
                                    &device_id,
                                    &udn,
                                )
                                .await;
                                queue_second_burst(
                                    &mut second_burst_devices,
                                    &mut second_burst_due,
                                    device_id,
                                    udn,
                                );
                            }
                        }
                        super::SsdpCommand::DeviceLeft(device_id) => {
                            second_burst_devices.retain(|(id, _)| id != &device_id);
                            if second_burst_devices.is_empty() {
                                second_burst_due = None;
                            }
                            if state.config.dlna().map(|c| c.enabled).unwrap_or(false) {
                                let udn = super::derive_device_udn(&device_id);
                                send_byebye_for_device_to(&socket, notify_dest, &udn).await;
                            }
                        }
                    }
                }
                _ = async {
                    if let Some(deadline) = second_burst_due {
                        tokio::time::sleep_until(deadline).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    second_burst_due = None;
                    let pending = std::mem::take(&mut second_burst_devices);
                    if state.config.dlna().map(|c| c.enabled).unwrap_or(false) {
                        for (device_id, udn) in pending {
                            send_alive_for_device_to(
                                &socket,
                                notify_dest,
                                bind.ip(),
                                bind.port(),
                                &device_id,
                                &udn,
                            )
                            .await;
                        }
                    }
                }
                _ = &mut refresh_sleep => {
                    refresh_sleep
                        .as_mut()
                        .reset(tokio::time::Instant::now() + next_notify_interval());
                    let enabled = state.config.dlna().map(|c| c.enabled).unwrap_or(false);
                    was_enabled = enabled;
                    if enabled {
                        for dev in state.dlna.online_renderers(&state) {
                            send_alive_for_device_to(
                                &socket,
                                notify_dest,
                                bind.ip(),
                                bind.port(),
                                &dev.device_id,
                                &dev.udn,
                            )
                            .await;
                        }
                    }
                }
            }
        }
    });
}
