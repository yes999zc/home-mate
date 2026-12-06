// SPDX-License-Identifier: AGPL-3.0-only

//! Capability-gated Bluetooth sink control & correlated receipt tracking (`bluetooth_sink`).

use super::frames::{CoreFrame, DeviceEvent, GatewayFrame};
use super::{seq_fresh, DeviceHub, HubState, PendingWaiter};
use crate::id;
use serde_json::json;
use tokio::sync::oneshot;

#[derive(Debug, Clone)]
pub struct BluetoothSlot {
    pub enabled: bool,
    pub connected: bool,
    pub peer_name: String,
    pub discoverable: bool,
    pub source: String,
    pub at_ms: u64,
    pub seq: u64,
}

impl DeviceHub {
    pub(super) fn handle_bluetooth_state(
        &self,
        st: &mut HubState,
        generation: u64,
        device: String,
        ts: u64,
        seq: u64,
        enabled: bool,
        connected: bool,
        peer_name: String,
        discoverable: bool,
        source: String,
        task_id: Option<String>,
    ) {
        if st.device_frame_stale(generation, &device) || !seq_fresh(st, &device, seq) {
            if let Some(tid) = task_id.as_ref() {
                if st
                    .pending
                    .get(tid)
                    .is_some_and(|w| w.generation == generation)
                {
                    if let Some(waiter) = st.pending.remove(tid) {
                        let _ = waiter.sender.send(GatewayFrame::BluetoothState {
                            device: device.clone(),
                            ts,
                            seq,
                            enabled,
                            connected,
                            peer_name: peer_name.clone(),
                            discoverable,
                            source: source.clone(),
                            task_id: Some(tid.clone()),
                        });
                    }
                }
            }
            st.record(
                "stale_event",
                json!({ "device": device, "seq": seq, "kind": "bluetooth_state" }),
            );
            return;
        }
        let arrival_seq = st.frame_seq;
        if let Some(slot) = st.devices.get_mut(&device) {
            slot.bluetooth = Some(BluetoothSlot {
                enabled,
                connected,
                peer_name: peer_name.clone(),
                discoverable,
                source: source.clone(),
                at_ms: id::now_ms(),
                seq: arrival_seq,
            });
        }
        st.record(
            "bluetooth_state",
            json!({
                "device": device,
                "enabled": enabled,
                "connected": connected,
                "peer_name": peer_name,
                "discoverable": discoverable,
                "source": source,
                "task_id": task_id,
            }),
        );
        if let Some(tid) = task_id.clone() {
            if let Some(waiter) = st.pending.remove(&tid) {
                if waiter.generation == generation {
                    let _ = waiter.sender.send(GatewayFrame::BluetoothState {
                        device: device.clone(),
                        ts,
                        seq,
                        enabled,
                        connected,
                        peer_name: peer_name.clone(),
                        discoverable,
                        source: source.clone(),
                        task_id: Some(tid),
                    });
                }
            }
        }
        self.emit_control(DeviceEvent::BluetoothState {
            device,
            ts,
            seq,
            enabled,
            connected,
            peer_name,
            discoverable,
            source,
            task_id,
        });
    }

    /// Capability-gated Bluetooth sink toggle (`bluetooth_sink`).
    /// Returns the task id and a correlated waiter for the answering
    /// `BluetoothState` fact on the same connection generation.
    pub fn bluetooth_set(
        &self,
        device: &str,
        enabled: bool,
    ) -> Result<(String, oneshot::Receiver<GatewayFrame>), String> {
        if !self.device_supports(device, "bluetooth_sink") {
            return Err(format!(
                "device '{device}' has no bluetooth_sink capability"
            ));
        }
        let task_id = id::next("B");
        let (tx, rx) = oneshot::channel();
        {
            let mut st = self.lock_state();
            if !st.devices.get(device).is_some_and(|d| d.online) {
                return Err(format!("device '{device}' is offline"));
            }
            st.record(
                "bluetooth_request",
                json!({ "device": device, "enabled": enabled, "task_id": task_id }),
            );
            let generation = Self::device_generation(&st, device);
            st.pending.insert(
                task_id.clone(),
                PendingWaiter {
                    sender: tx,
                    generation,
                },
            );
        }
        let frame = CoreFrame::BluetoothSet {
            task_id: task_id.clone(),
            device: device.to_string(),
            enabled,
        };
        if let Err(e) = self.send_to_device(device, frame) {
            let mut st = self.lock_state();
            st.pending.remove(&task_id);
            return Err(e);
        }
        Ok((task_id, rx))
    }

    /// Unified management operation for toggling a device's Bluetooth sink
    /// (`bluetooth_sink` capability) and waiting for the correlated device
    /// receipt. Shared by HTTP management API, voice tool `system.bluetooth`,
    /// and voice local fast-path so all surfaces stay 100% in sync.
    pub async fn set_bluetooth_confirmed(
        &self,
        device: &str,
        enabled: bool,
        timeout: std::time::Duration,
    ) -> Result<serde_json::Value, String> {
        let (task_id, mut rx) = self.bluetooth_set(device, enabled)?;
        match tokio::time::timeout(timeout, &mut rx).await {
            Ok(Ok(GatewayFrame::BluetoothState {
                device: frame_device,
                enabled: reported_enabled,
                connected,
                peer_name,
                discoverable,
                source,
                ..
            })) => {
                if frame_device != device || reported_enabled != enabled {
                    return Ok(json!({
                        "applied": false,
                        "stage": "mismatch",
                        "task_id": task_id,
                        "device": device,
                        "reported_device": frame_device,
                        "requested_enabled": enabled,
                        "enabled": reported_enabled,
                        "connected": connected,
                        "peer_name": peer_name,
                        "discoverable": discoverable,
                        "source": source,
                        "detail": format!(
                            "device BluetoothState mismatch: expected device={device} enabled={enabled}, got device={frame_device} enabled={reported_enabled}"
                        ),
                    }));
                }
                Ok(json!({
                    "applied": true,
                    "stage": "device_confirmed",
                    "task_id": task_id,
                    "device": device,
                    "enabled": reported_enabled,
                    "connected": connected,
                    "peer_name": peer_name,
                    "discoverable": discoverable,
                    "source": source,
                }))
            }
            _ => {
                self.lock_state().pending.remove(&task_id);
                Ok(json!({
                    "applied": false,
                    "stage": "unknown",
                    "task_id": task_id,
                    "device": device,
                    "detail": format!(
                        "no correlated BluetoothState within {}s - check the device link and voice log",
                        timeout.as_secs()
                    ),
                }))
            }
        }
    }

    /// Last reported Bluetooth sink state for `device`, if any.
    pub fn device_bluetooth(&self, device: &str) -> Option<BluetoothSlot> {
        self.lock_state()
            .devices
            .get(device)
            .and_then(|d| d.bluetooth.clone())
    }
}
