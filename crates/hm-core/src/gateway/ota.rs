// SPDX-License-Identifier: AGPL-3.0-only

//! Contract v0.36: gateway-side glue for the console-driven silent upgrade
//! loop (`ota_self_install` capability). The hub only routes: the command
//! frame goes out on the device's owning connection, the progress facts come
//! back attributed through that same connection, and the per-device state
//! machine lives in `crate::ota::OtaService` — nothing here interprets
//! progress beyond attribution and audit.

use super::frames::{DeviceEvent, OTA_SELF_INSTALL_CAPABILITY};
use super::DeviceHub;
use serde_json::json;

/// Contract v0.36: the optional machine-readable gateway package version_code
/// (Android versionCode of the gateway APK) from the hello's extension
/// fields. The OTA loop reads it back on the post-install reconnect to
/// derive "done" — the gateway never sends a done frame.
pub(crate) fn parse_hello_version_code(hello_extra: &serde_json::Value) -> Option<u32> {
    hello_extra
        .get("gateway_version_code")
        .and_then(|v| v.as_u64())
        .and_then(|v| u32::try_from(v).ok())
}

impl DeviceHub {
    /// Hand a capable gateway the APK it should silently self-install
    /// (`CoreFrame::OtaUpgrade`, Control tier). The DEVICE's declaration is
    /// the only gate — never a brand/model name — because an older gateway
    /// skips an unknown runtime frame silently, and a send that is silently
    /// ignored must never be reported as success. Refuses offline devices.
    pub fn ota_upgrade(
        &self,
        device: &str,
        url: &str,
        sha256: &str,
        version_code: u32,
    ) -> Result<(), String> {
        if !self.device_supports(device, OTA_SELF_INSTALL_CAPABILITY) {
            return Err(format!(
                "device '{device}' has no {OTA_SELF_INSTALL_CAPABILITY} capability"
            ));
        }
        {
            let st = self.lock_state();
            if !st.devices.get(device).is_some_and(|d| d.online) {
                return Err(format!("device '{device}' is offline"));
            }
        }
        self.record_ota_command(device, url, sha256, version_code);
        self.send_to_device(
            device,
            super::frames::CoreFrame::OtaUpgrade {
                url: url.to_string(),
                sha256: sha256.to_string(),
                version_code,
            },
        )
    }

    /// Last-seen online flag for this device (slot truth, not connection
    /// bookkeeping). Used by the OTA apply pre-flight so an offline device
    /// is an honest 409 before any state is touched.
    pub fn device_online(&self, device: &str) -> bool {
        self.lock_state()
            .devices
            .get(device)
            .is_some_and(|d| d.online)
    }

    /// Contract v0.36: register the OtaService's progress receiver. The hub
    /// hands `OtaProgress` events to this sink AFTER releasing hub.state;
    /// unbounded MPSC `send` never blocks and never takes a lock.
    pub fn set_ota_progress_sink(&self, tx: tokio::sync::mpsc::UnboundedSender<DeviceEvent>) {
        *crate::lock_or_recover(&self.ota_progress_sink, "hub.ota_progress_sink") = Some(tx);
    }

    /// Contract v0.36: hand one `OtaProgress` event to the OtaService. MUST
    /// be called WITHOUT hub.state held (the reader releases first — see
    /// `handle_progress_frame`). Unbounded MPSC send: non-blocking, lock-free.
    pub fn deliver_ota_progress(&self, ev: DeviceEvent) {
        let sink = crate::lock_or_recover(&self.ota_progress_sink, "hub.ota_progress_sink");
        if let Some(tx) = sink.as_ref() {
            let _ = tx.send(ev);
        }
    }

    /// The gateway package version_code this device's connection announced at
    /// hello (`gateway_version_code`, additive optional field). None = an
    /// older gateway that does not say; the OTA machine then only ever sees
    /// the 5-minute silence timeout.
    pub fn device_gateway_version_code(&self, device: &str) -> Option<u32> {
        let st = self.lock_state();
        let conn_id = st.device_to_conn.get(device)?;
        st.ota_version_code_by_conn.get(conn_id).copied()
    }

    /// Remote peer IP of the gateway TCP connection, used for one-time OTA
    /// download token IP-binding (contract v0.36).
    pub fn device_peer_ip(&self, device: &str) -> Option<std::net::IpAddr> {
        let st = self.lock_state();
        let conn_id = st.device_to_conn.get(device)?;
        st.connections
            .get(conn_id)
            .and_then(|c| c.peer_addr)
            .map(|a| a.ip())
    }

    /// Local IP on which `hm-core` accepted the gateway's TCP connection.
    /// The one-time APK download URL is built on THIS host: loopback stays
    /// `127.0.0.1` in standalone mode, and the core's LAN/Tailscale IP is
    /// advertised in household mode (never the gateway's own peer IP).
    pub fn device_local_ip(&self, device: &str) -> Option<std::net::IpAddr> {
        let st = self.lock_state();
        let conn_id = st.device_to_conn.get(device)?;
        st.connections
            .get(conn_id)
            .and_then(|c| c.local_addr)
            .map(|a| a.ip())
    }

    fn record_ota_command(&self, device: &str, url: &str, sha256: &str, version_code: u32) {
        self.lock_state().record(
            "ota_command",
            json!({ "device": device, "sha256": sha256, "version_code": version_code,
                    "url_host": url.split("://").nth(1).and_then(|r| r.split('/').next())
                        .unwrap_or_default() }),
        );
    }
}

/// Route one `ota_progress` frame. The fixed wire frame carries no device
/// field: the fact belongs to the sending connection. A connection owning
/// exactly one device (the product shape: one gateway per unit) attributes
/// unambiguously; anything else is recorded as unattributable instead of
/// guessed — a multi-device hub with two in-flight OTAs must never mix up
/// progress. Stale generations are dropped like every other frame.
/// R1 field blocker #2 ROOT CAUSE (serial-136): `handle_frame` holds the
/// `hub.state` guard across its whole frame dispatch, so THIS function takes
/// the CALLER's guard (`st`) and must NEVER call `hub.lock_state()` — a
/// second acquisition here is a same-thread re-entrant std-Mutex deadlock
/// (deterministic on the first progress frame; every worker cascades into
/// futex waits behind it). Delivering via the unbounded sink while the
/// caller's guard is held is safe: `send` never blocks and never takes
/// another lock. OtaProgress also no longer rides the shared control
/// broadcast, so the voice pipeline never wakes on it.
pub(super) fn handle_progress_frame(
    hub: &DeviceHub,
    st: &mut super::HubState,
    generation: u64,
    stage: String,
    percent: Option<u8>,
    error: Option<String>,
    version_code: Option<u32>,
) {
    if !st.conn_is_live(generation) {
        st.record(
            "stale_event",
            json!({ "kind": "ota_progress", "generation": generation }),
        );
        return;
    }
    let owned: Vec<String> = st
        .device_to_conn
        .iter()
        .filter(|(_, &owner)| owner == generation)
        .map(|(id, _)| id.clone())
        .collect();
    let device_count = owned.len();
    let Some(device) = (if device_count == 1 {
        owned.into_iter().next()
    } else {
        None
    }) else {
        st.record(
            "ota_progress_unattributed",
            json!({ "generation": generation, "stage": stage, "devices": device_count }),
        );
        return;
    };
    st.record(
        "ota_progress",
        json!({ "device": device, "stage": stage, "percent": percent,
                "error": error, "version_code": version_code }),
    );
    hub.deliver_ota_progress(DeviceEvent::OtaProgress {
        device,
        stage,
        percent,
        error,
        version_code,
    });
}

/// Test-only construction helpers shared with `crate::ota`'s state-machine
/// tests. Device/connection slots are hub-private on purpose; everything
/// here sits behind cfg(test) so production builds never see it.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::gateway::frames::HelloDevice;
    use crate::gateway::outbound::outbound_channel;
    use crate::gateway::{ConnSlot, DeviceSlot};

    fn device_slot(descriptor: HelloDevice, online: bool) -> DeviceSlot {
        DeviceSlot {
            descriptor,
            generation: 1,
            last_seq: 0,
            online,
            volume: None,
            volume_at_ms: None,
            volume_seq: 0,
            bluetooth: None,
            aec_enabled: None,
            aec_tail_ms: None,
            aec_tail_samples: None,
            aec_sample_rate: None,
            aec_provenance: None,
            profile_version: None,
            echo_health: None,
            echo_degraded_ms: None,
            echo_health_reason: None,
            northbound: None,
            gateway_boot_id: None,
            state_revision: None,
            capability_fingerprint: None,
            config_blocks: Default::default(),
            active_kws_generation: None,
            reserved_loopback: false,
            reserved_authenticated: false,
            last_unauth_lan: false,
        }
    }

    pub(crate) fn descriptor(device: &str, caps: &[&str]) -> HelloDevice {
        HelloDevice {
            stable_id: device.into(),
            model: "r1-test".into(),
            firmware: None,
            capabilities: caps.iter().map(|c| c.to_string()).collect(),
            audio_profile: "default".into(),
            wifi_ssid: None,
            default_kws_threshold: None,
            default_kws_score: None,
        }
    }

    /// One gateway connection (generation `generation`) owning exactly one
    /// device, loopback peer, authenticated — the product shape for R1.
    pub(crate) fn attach_single_device_gateway(
        hub: &DeviceHub,
        generation: u64,
        device: &str,
        caps: &[&str],
        online: bool,
    ) {
        attach_single_device_gateway_with_addrs(
            hub,
            generation,
            device,
            caps,
            online,
            Some(std::net::SocketAddr::from(([127, 0, 0, 1], 40000))),
            Some(std::net::SocketAddr::from(([127, 0, 0, 1], 8932))),
        );
    }

    pub(crate) fn attach_single_device_gateway_with_addrs(
        hub: &DeviceHub,
        generation: u64,
        device: &str,
        caps: &[&str],
        online: bool,
        peer_addr: Option<std::net::SocketAddr>,
        local_addr: Option<std::net::SocketAddr>,
    ) {
        let (tx, rx) = outbound_channel();
        // Keep the receiver alive (leaked, test-only) so command frames can
        // actually be enqueued instead of hitting a closed channel.
        std::mem::forget(rx);
        {
            let mut st = hub.lock_state();
            if st.generation < generation {
                st.generation = generation;
            }
            st.connections.insert(
                generation,
                ConnSlot {
                    gateway: "home-mate-gateway-android".into(),
                    gateway_version: Some("0.1.0".into()),
                    protocol_operating: 2,
                    peer_addr,
                    local_addr,
                    authenticated: true,
                    devices: [device.to_string()].into_iter().collect(),
                    outbound: tx,
                    retirement: None,
                },
            );
            st.device_to_conn.insert(device.to_string(), generation);
            let slot = device_slot(descriptor(device, caps), online);
            st.devices.insert(device.to_string(), slot);
        }
    }

    pub(crate) fn set_gateway_version_code(hub: &DeviceHub, generation: u64, vc: u32) {
        hub.lock_state()
            .ota_version_code_by_conn
            .insert(generation, vc);
    }

    /// The hub ring's `ota_command` entries (audit of what was dispatched).
    pub(crate) fn ota_command_log(hub: &DeviceHub) -> Vec<serde_json::Value> {
        hub.lock_state()
            .ring
            .iter()
            .filter(|e| e["kind"] == "ota_command")
            .cloned()
            .collect()
    }

    /// Register (or replace) one device slot on the hub without a new
    /// connection — for capability-gate and sibling-device tests.
    pub(crate) fn insert_device(hub: &DeviceHub, device: &str, caps: &[&str], online: bool) {
        hub.lock_state().devices.insert(
            device.to_string(),
            device_slot(descriptor(device, caps), online),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::frames::{CoreFrame, GatewayFrame, HelloDevice};
    use crate::gateway::outbound::outbound_channel;

    fn descriptor(caps: &[&str]) -> HelloDevice {
        HelloDevice {
            stable_id: "r1-a".into(),
            model: "test-model".into(),
            firmware: None,
            capabilities: caps.iter().map(|c| c.to_string()).collect(),
            audio_profile: "default".into(),
            wifi_ssid: None,
            default_kws_threshold: None,
            default_kws_score: None,
        }
    }

    fn test_device_slot(desc: HelloDevice) -> crate::gateway::DeviceSlot {
        crate::gateway::DeviceSlot {
            descriptor: desc,
            generation: 1,
            last_seq: 0,
            online: true,
            volume: None,
            volume_at_ms: None,
            volume_seq: 0,
            bluetooth: None,
            aec_enabled: None,
            aec_tail_ms: None,
            aec_tail_samples: None,
            aec_sample_rate: None,
            aec_provenance: None,
            profile_version: None,
            echo_health: None,
            echo_degraded_ms: None,
            echo_health_reason: None,
            northbound: None,
            gateway_boot_id: None,
            state_revision: None,
            capability_fingerprint: None,
            config_blocks: Default::default(),
            active_kws_generation: None,
            reserved_loopback: false,
            reserved_authenticated: false,
            last_unauth_lan: false,
        }
    }

    /// A Linux-shaped device (a Dot-class descriptor without the OTA
    /// capability): the command must be refused BEFORE any frame is enqueued,
    /// so a legacy gateway can never even see `ota_upgrade`.
    #[test]
    fn ota_upgrade_is_refused_without_capability_and_never_enqueues() {
        let hub = DeviceHub::new();
        let (tx, mut rx) = outbound_channel();
        hub.attach_test_outbound(1, tx);
        {
            let mut st = hub.lock_state();
            st.devices.insert(
                "r1-a".into(),
                test_device_slot(descriptor(&["play_stream", "kws"])),
            );
        }
        let err = hub
            .ota_upgrade(
                "r1-a",
                "http://127.0.0.1:8930/ota/file/t",
                &"a".repeat(64),
                7,
            )
            .unwrap_err();
        assert!(err.contains("ota_self_install"), "{err}");
        assert!(rx.try_recv().is_err(), "no frame may be enqueued");
    }

    #[test]
    fn ota_upgrade_is_refused_when_offline_even_if_capable() {
        let hub = DeviceHub::new();
        let (tx, mut rx) = outbound_channel();
        hub.attach_test_outbound(1, tx);
        {
            let mut st = hub.lock_state();
            let mut slot = test_device_slot(descriptor(&[OTA_SELF_INSTALL_CAPABILITY]));
            slot.online = false;
            st.devices.insert("r1-a".into(), slot);
        }
        let err = hub
            .ota_upgrade(
                "r1-a",
                "http://127.0.0.1:8930/ota/file/t",
                &"a".repeat(64),
                7,
            )
            .unwrap_err();
        assert!(err.contains("offline"), "{err}");
        assert!(rx.try_recv().is_err(), "no frame may be enqueued");
    }

    #[test]
    fn ota_upgrade_serializes_to_the_fixed_wire_shape_and_enqueues_on_control() {
        let hub = DeviceHub::new();
        let (tx, mut rx) = outbound_channel();
        hub.attach_test_outbound(1, tx);
        {
            let mut st = hub.lock_state();
            let mut slot = test_device_slot(descriptor(&[OTA_SELF_INSTALL_CAPABILITY]));
            slot.online = true;
            st.devices.insert("r1-a".into(), slot);
            st.device_to_conn.insert("r1-a".into(), 1);
        }
        hub.ota_upgrade(
            "r1-a",
            "http://127.0.0.1:8930/ota/file/tok",
            &"ab".repeat(32),
            42,
        )
        .unwrap();
        let frame = rx.try_recv().unwrap();
        let wire = serde_json::to_value(&frame).unwrap();
        assert_eq!(wire["type"], "ota_upgrade");
        assert_eq!(wire["url"], "http://127.0.0.1:8930/ota/file/tok");
        assert_eq!(wire["sha256"], "ab".repeat(32));
        assert_eq!(wire["version_code"], 42);
        assert!(
            wire.get("device").is_none(),
            "the fixed contract frame carries no device field: {wire}"
        );
        assert!(matches!(frame, CoreFrame::OtaUpgrade { .. }));
    }

    /// Unknown-frame tolerance, core side: a gateway that speaks the current
    /// protocol can grow new frame types. An older peer's decoder rejects the
    /// unknown `type` tag at serde level; the reader's documented treatment
    /// (see `serve_connection_with_peer`) is warn + skip, never fatal. This
    /// pins the mechanism both directions rely on.
    #[test]
    fn ota_frames_roundtrip_on_the_new_core_and_fail_decode_as_unknown_on_old_shapes() {
        let progress =
            r#"{"type":"ota_progress","stage":"downloading","percent":10,"version_code":null}"#;
        let parsed = serde_json::from_str::<GatewayFrame>(progress).unwrap();
        assert!(matches!(parsed, GatewayFrame::OtaProgress { .. }));
        let upgrade =
            r#"{"type":"ota_upgrade","url":"http://x/y.apk","sha256":"ab","version_code":1}"#;
        let parsed = serde_json::from_str::<CoreFrame>(upgrade).unwrap();
        assert!(matches!(parsed, CoreFrame::OtaUpgrade { .. }));
        // A pre-v0.36 enum (simulated by a closed set without the new tags)
        // rejects the same lines: that Err is the logged-and-skipped path.
        #[derive(serde::Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        #[allow(dead_code)]
        enum LegacyFrame {
            Wake { device: String },
        }
        assert!(serde_json::from_str::<LegacyFrame>(progress).is_err());
        assert!(serde_json::from_str::<LegacyFrame>(upgrade).is_err());
    }

    /// The Android lane serializes progress with ALL keys present and
    /// explicit nulls (`percent:null,error:null,version_code:null`). serde
    /// Option fields decode null as None, so both shapes (absent and null)
    /// must parse identically.
    #[test]
    fn ota_progress_decodes_with_all_keys_present_and_explicit_nulls() {
        let frame = serde_json::from_str::<GatewayFrame>(
            r#"{"type":"ota_progress","stage":"verifying","percent":null,"error":null,"version_code":null}"#,
        )
        .expect("explicit-null shape must decode");
        match frame {
            GatewayFrame::OtaProgress {
                stage,
                percent,
                error,
                version_code,
            } => {
                assert_eq!(stage, "verifying");
                assert_eq!(percent, None);
                assert_eq!(error, None);
                assert_eq!(version_code, None);
            }
            other => panic!("expected OtaProgress, got {other:?}"),
        }
    }

    #[test]
    fn progress_frame_from_a_single_device_connection_is_attributed_and_emitted() {
        let hub = DeviceHub::new();
        {
            let mut st = hub.lock_state();
            st.generation = 1;
            st.connections.insert(
                1,
                super::super::ConnSlot {
                    gateway: "home-mate-gateway-android".into(),
                    gateway_version: Some("0.1.0".into()),
                    protocol_operating: 2,
                    peer_addr: None,
                    local_addr: None,
                    authenticated: true,
                    devices: ["r1-a".to_string()].into_iter().collect(),
                    outbound: outbound_channel().0,
                    retirement: None,
                },
            );
            st.device_to_conn.insert("r1-a".into(), 1);
        }
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel::<DeviceEvent>();
        hub.set_ota_progress_sink(progress_tx);
        let mut st = hub.lock_state();
        handle_progress_frame(
            &hub,
            &mut st,
            1,
            "downloading".into(),
            Some(35),
            None,
            Some(41),
        );
        drop(st);
        let ev = progress_rx
            .try_recv()
            .expect("progress event must arrive on the dedicated sink");
        match ev {
            DeviceEvent::OtaProgress {
                device,
                stage,
                percent,
                error,
                version_code,
            } => {
                assert_eq!(device, "r1-a");
                assert_eq!(stage, "downloading");
                assert_eq!(percent, Some(35));
                assert_eq!(error, None);
                assert_eq!(version_code, Some(41));
            }
            other => panic!("expected OtaProgress, got {other:?}"),
        }
    }

    #[test]
    fn progress_frame_from_a_multi_device_connection_is_recorded_unattributed() {
        let hub = DeviceHub::new();
        {
            let mut st = hub.lock_state();
            st.generation = 1;
            st.connections.insert(
                1,
                super::super::ConnSlot {
                    gateway: "hub".into(),
                    gateway_version: None,
                    protocol_operating: 2,
                    peer_addr: None,
                    local_addr: None,
                    authenticated: true,
                    devices: ["a".to_string(), "b".to_string()].into_iter().collect(),
                    outbound: outbound_channel().0,
                    retirement: None,
                },
            );
            st.device_to_conn.insert("a".into(), 1);
            st.device_to_conn.insert("b".into(), 1);
        }
        let mut st = hub.lock_state();
        handle_progress_frame(&hub, &mut st, 1, "installing".into(), None, None, None);
        let last = st.ring.back().unwrap();
        assert_eq!(last["kind"], "ota_progress_unattributed", "{last}");
    }
}
