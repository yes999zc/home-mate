// SPDX-License-Identifier: AGPL-3.0-only

//! Northbound v2 camera capture waiters and strict Baseline JPEG validation.
//!
//! Lock discipline: `hub.pending_camera` and `hub.state` are NEVER acquired
//! simultaneously. `handle_frame` drops `hub.state` before running
//! [`PostFrameAction::execute`], and [`DeviceHub::request_camera_capture`]
//! drops `hub.state` before inserting into `pending_camera`.

use super::frames::{CoreFrame, CAMERA_CAPABILITY};
use super::outbound::OutboundTier;
use super::{DeviceHub, HubState};
use crate::id;
use crate::image_util::{validate_baseline_jpeg, ImageLimits, ImageValidationError};
use base64::Engine;
use std::time::Duration;
use tokio::sync::oneshot;

pub const DEFAULT_CAMERA_CAPTURE_TIMEOUT: Duration = Duration::from_secs(8);
pub const DEFAULT_CAMERA_MAX_WIDTH: u32 = 640;
pub const DEFAULT_CAMERA_QUALITY: u8 = 12;
pub const CAMERA_MAX_B64_BYTES: usize = 128 * 1024;
pub const CAMERA_MAX_JPEG_BYTES: usize = 96 * 1024;
pub const CAMERA_MAX_WIDTH: u32 = 2048;
pub const CAMERA_MAX_HEIGHT: u32 = 2048;
pub const MAX_PENDING_CAMERA_WAITERS: usize = 64;

pub(super) struct PendingCameraWaiter {
    pub(super) sender: oneshot::Sender<Result<CameraCaptureResult, CameraCaptureError>>,
    pub(super) generation: u64,
    pub(super) device: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraCaptureResult {
    pub task_id: String,
    pub device: String,
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub jpeg_bytes: Vec<u8>,
    pub image_b64: String,
    pub ts_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CameraCaptureError {
    #[error("unknown device '{0}'")]
    UnknownDevice(String),
    #[error("device '{0}' does not advertise camera capability")]
    Unsupported(String),
    #[error("device '{0}' is offline")]
    Offline(String),
    #[error("too many in-flight camera capture requests")]
    TooManyPending,
    #[error("camera capture timed out after {0} ms")]
    Timeout(u128),
    #[error("camera capture transport error: {0}")]
    Transport(String),
    #[error("camera device failed: {0}")]
    DeviceFailed(String),
    #[error("invalid camera_frame: {0}")]
    InvalidFrame(String),
}

pub(super) enum PostFrameAction {
    RetireCameraConn(u64),
    RetireCameraDevice {
        generation: u64,
        device: String,
    },
    ResolveCameraFrame {
        generation: u64,
        task_id: String,
        device: String,
        format: String,
        width: u32,
        height: u32,
        image_b64: Option<String>,
        error: Option<String>,
        ts_ms: u64,
    },
}

impl PostFrameAction {
    pub(super) fn execute_all(actions: Vec<Self>, hub: &DeviceHub) {
        for action in actions {
            action.execute(hub);
        }
    }

    pub(super) fn execute(self, hub: &DeviceHub) {
        match self {
            Self::RetireCameraConn(generation) => hub.retire_camera_waiters(generation),
            Self::RetireCameraDevice { generation, device } => {
                hub.retire_device_camera_waiters(generation, &device);
            }
            Self::ResolveCameraFrame {
                generation,
                task_id,
                device,
                format,
                width,
                height,
                image_b64,
                error,
                ts_ms,
            } => {
                hub.resolve_camera_frame(
                    generation, task_id, device, format, width, height, image_b64, error, ts_ms,
                );
            }
        }
    }
}

struct PendingCameraGuard<'a> {
    hub: &'a DeviceHub,
    task_id: String,
    active: bool,
}

impl Drop for PendingCameraGuard<'_> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut pending = crate::lock_or_recover(&self.hub.pending_camera, "hub.pending_camera");
        pending.remove(&self.task_id);
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_camera_frame(
    task_id: &str,
    device: &str,
    format: &str,
    width: u32,
    height: u32,
    image_b64: Option<String>,
    error: Option<String>,
    ts_ms: u64,
) -> Result<CameraCaptureResult, CameraCaptureError> {
    if let Some(err_msg) = error.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return Err(CameraCaptureError::DeviceFailed(err_msg.to_string()));
    }
    if format.trim() != "jpeg" {
        return Err(CameraCaptureError::InvalidFrame(format!(
            "unsupported camera_frame format '{}'; expected 'jpeg'",
            format.trim()
        )));
    }
    let b64 = image_b64
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CameraCaptureError::InvalidFrame("missing camera_frame image_b64".into()))?;
    if b64.len() > CAMERA_MAX_B64_BYTES {
        return Err(CameraCaptureError::InvalidFrame(format!(
            "camera_frame image_b64 {} bytes exceeds {} byte limit",
            b64.len(),
            CAMERA_MAX_B64_BYTES
        )));
    }
    let jpeg_bytes = base64::engine::general_purpose::STANDARD
        .decode(&b64)
        .map_err(|e| CameraCaptureError::InvalidFrame(format!("invalid base64 image_b64: {e}")))?;

    let validated = validate_baseline_jpeg(
        &jpeg_bytes,
        ImageLimits {
            min_bytes: 24,
            max_bytes: CAMERA_MAX_JPEG_BYTES,
            max_width: CAMERA_MAX_WIDTH,
            max_height: CAMERA_MAX_HEIGHT,
        },
    )
    .map_err(|err| match err {
        ImageValidationError::TooLarge(msg) | ImageValidationError::Invalid(msg) => {
            CameraCaptureError::InvalidFrame(msg)
        }
    })?;

    if width == 0 || height == 0 || width != validated.width || height != validated.height {
        return Err(CameraCaptureError::InvalidFrame(format!(
            "camera_frame dimensions {width}x{height} do not match JPEG SOF0 {}x{}",
            validated.width, validated.height
        )));
    }

    Ok(CameraCaptureResult {
        task_id: task_id.to_string(),
        device: device.to_string(),
        format: "jpeg".into(),
        width,
        height,
        jpeg_bytes,
        image_b64: b64,
        ts_ms,
    })
}

impl DeviceHub {
    /// Request one on-demand JPEG snapshot from an online device declaring
    /// `"camera"`. Waits at most `timeout` for the matching `camera_frame`.
    pub async fn request_camera_capture(
        &self,
        device: &str,
        max_width: u32,
        quality: u8,
        timeout: Duration,
    ) -> Result<CameraCaptureResult, CameraCaptureError> {
        let (generation, outbound) = {
            let st = self.lock_state();
            let slot = st
                .devices
                .get(device)
                .ok_or_else(|| CameraCaptureError::UnknownDevice(device.to_string()))?;
            if !slot
                .descriptor
                .capabilities
                .iter()
                .any(|c| c == CAMERA_CAPABILITY)
            {
                return Err(CameraCaptureError::Unsupported(device.to_string()));
            }
            if !slot.online {
                return Err(CameraCaptureError::Offline(device.to_string()));
            }
            Self::resolve_device_outbound(&st, device).map_err(CameraCaptureError::Transport)?
        };

        let task_id = id::next("cam");
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = crate::lock_or_recover(&self.pending_camera, "hub.pending_camera");
            if pending.len() >= MAX_PENDING_CAMERA_WAITERS {
                return Err(CameraCaptureError::TooManyPending);
            }
            pending.insert(
                task_id.clone(),
                PendingCameraWaiter {
                    sender: tx,
                    generation,
                    device: device.to_string(),
                },
            );
        }

        let mut guard = PendingCameraGuard {
            hub: self,
            task_id: task_id.clone(),
            active: true,
        };

        // Re-check device/connection freshness after registering the waiter so
        // a disconnect or reclaim in the gap between locks never strands it.
        {
            let st = self.lock_state();
            let online = st.devices.get(device).is_some_and(|d| d.online);
            if !online || st.device_frame_stale(generation, device) {
                return Err(CameraCaptureError::Transport(
                    "device connection changed before camera_capture".into(),
                ));
            }
        }

        let eff_width = if max_width == 0 {
            DEFAULT_CAMERA_MAX_WIDTH
        } else {
            max_width
        };
        let eff_quality = if quality == 0 {
            DEFAULT_CAMERA_QUALITY
        } else {
            quality
        };
        let frame = CoreFrame::CameraCapture {
            task_id,
            device: device.to_string(),
            max_width: eff_width,
            quality: eff_quality,
        };
        self.send_via_outbound_tier(&outbound, OutboundTier::Control, frame)
            .map_err(CameraCaptureError::Transport)?;

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => {
                guard.active = false;
                result
            }
            Ok(Err(_)) => {
                guard.active = false;
                Err(CameraCaptureError::Transport(
                    "camera capture waiter retired on connection close".into(),
                ))
            }
            Err(_) => Err(CameraCaptureError::Timeout(timeout.as_millis())),
        }
    }

    pub(super) fn retire_camera_waiters(&self, generation: u64) {
        let mut pending = crate::lock_or_recover(&self.pending_camera, "hub.pending_camera");
        pending.retain(|_, w| w.generation != generation);
    }

    pub(super) fn retire_device_camera_waiters(&self, generation: u64, device: &str) {
        let mut pending = crate::lock_or_recover(&self.pending_camera, "hub.pending_camera");
        pending.retain(|_, w| !(w.generation == generation && w.device == device));
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_camera_frame(
        &self,
        generation: u64,
        task_id: String,
        device: String,
        format: String,
        width: u32,
        height: u32,
        image_b64: Option<String>,
        error: Option<String>,
        ts_ms: u64,
    ) {
        // Validate and decode JPEG completely outside hub.state and pending_camera.
        let outcome = validate_camera_frame(
            &task_id, &device, &format, width, height, image_b64, error, ts_ms,
        );

        let waiter = {
            let mut pending = crate::lock_or_recover(&self.pending_camera, "hub.pending_camera");
            if pending
                .get(&task_id)
                .is_some_and(|w| w.generation == generation)
            {
                pending.remove(&task_id)
            } else {
                None
            }
        };

        if let Some(waiter) = waiter {
            let outcome = if waiter.device != device {
                Err(CameraCaptureError::InvalidFrame(format!(
                    "camera_frame device mismatch: expected '{}', got '{device}'",
                    waiter.device
                )))
            } else {
                outcome
            };
            let _ = waiter.sender.send(outcome);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn on_camera_frame(
        st: &mut HubState,
        generation: u64,
        task_id: String,
        device: String,
        format: String,
        width: u32,
        height: u32,
        image_b64: Option<String>,
        error: Option<String>,
        ts_ms: u64,
    ) -> Option<PostFrameAction> {
        if st.device_frame_stale(generation, &device) {
            st.record(
                "stale_event",
                serde_json::json!({ "device": device, "kind": "camera_frame" }),
            );
            return None;
        }
        st.record(
            "camera_frame",
            serde_json::json!({
                "task_id": task_id,
                "device": device,
                "format": format,
                "width": width,
                "height": height,
                "b64_len": image_b64.as_ref().map_or(0, String::len),
                "error": error,
            }),
        );
        Some(PostFrameAction::ResolveCameraFrame {
            generation,
            task_id,
            device,
            format,
            width,
            height,
            image_b64,
            error,
            ts_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::frames::{GatewayFrame, HelloDevice};
    use crate::gateway::ota::test_support::{attach_single_device_gateway, descriptor};
    use crate::gateway::outbound::{outbound_channel, OutboundSender};
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    fn make_jpeg(sof_marker: u8, width: u16, height: u16, extra_bytes: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + extra_bytes);
        out.extend_from_slice(&[0xFF, 0xD8]);
        out.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x0A, b'J', b'F', b'I', b'F', 0, 1, 1, 0]);
        out.extend_from_slice(&[0xFF, sof_marker, 0x00, 0x0B, 8]);
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&[1, 1, 0x11, 0]);
        out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 1, 1, 0, 0, 63, 0]);
        out.resize(out.len() + extra_bytes, 0x55);
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }

    fn make_png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(33);
        out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        out
    }

    async fn connect_tcp_gateway(
        hub: &Arc<DeviceHub>,
        gateway_name: &str,
        devices: Vec<HelloDevice>,
    ) -> (
        BufReader<tokio::net::tcp::OwnedReadHalf>,
        tokio::net::tcp::OwnedWriteHalf,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hub_srv = hub.clone();
        let srv = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let _ = hub_srv.serve_connection(stream).await;
            }
        });

        let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (rd, mut wr) = stream.into_split();
        let mut reader = BufReader::new(rd);

        let hello = GatewayFrame::Hello {
            protocol: crate::DEVICE_PROTOCOL_VERSION,
            min_protocol: crate::DEVICE_PROTOCOL_VERSION,
            supported_versions: vec![crate::DEVICE_PROTOCOL_VERSION],
            gateway: gateway_name.into(),
            gateway_version: "0.1.0".into(),
            devices,
            aec_tail_ms: None,
            profile_version: None,
            auth_token: None,
        };
        let mut line = serde_json::to_string(&hello).unwrap();
        line.push('\n');
        wr.write_all(line.as_bytes()).await.unwrap();

        let mut buf = String::new();
        reader.read_line(&mut buf).await.unwrap();
        assert!(buf.contains("hello_ack"), "expected hello_ack, got: {buf}");
        // Drain initial TimeSet frame.
        buf.clear();
        reader.read_line(&mut buf).await.unwrap();
        assert!(buf.contains("time_set"), "expected time_set, got: {buf}");

        (reader, wr, srv)
    }

    #[test]
    fn default_camera_constants_and_control_tier() {
        assert_eq!(DEFAULT_CAMERA_CAPTURE_TIMEOUT, Duration::from_secs(8));
        assert_eq!(CAMERA_MAX_B64_BYTES, 128 * 1024);
        assert_eq!(CAMERA_MAX_JPEG_BYTES, 96 * 1024);

        let frame = CoreFrame::CameraCapture {
            task_id: "cam-1".into(),
            device: "esp32-box".into(),
            max_width: 640,
            quality: 12,
        };
        assert_eq!(
            OutboundSender::default_tier_for(&frame),
            OutboundTier::Control
        );
    }

    #[tokio::test]
    async fn capability_and_waiter_bound_gates() {
        let hub = DeviceHub::new();

        // Unknown device
        let err = hub
            .request_camera_capture("missing", 640, 12, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert!(matches!(err, CameraCaptureError::UnknownDevice(_)));

        // Unsupported device
        attach_single_device_gateway(&hub, 1, "dot2-plain", &[], true);
        let err = hub
            .request_camera_capture("dot2-plain", 640, 12, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert!(matches!(err, CameraCaptureError::Unsupported(_)));

        // Offline device with camera capability
        attach_single_device_gateway(&hub, 2, "esp32-off", &[CAMERA_CAPABILITY], false);
        let err = hub
            .request_camera_capture("esp32-off", 640, 12, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert!(matches!(err, CameraCaptureError::Offline(_)));

        // Bounded MAX_PENDING_CAMERA_WAITERS
        attach_single_device_gateway(&hub, 3, "esp32-on", &[CAMERA_CAPABILITY], true);
        let mut guards = Vec::new();
        {
            let mut pending = crate::lock_or_recover(&hub.pending_camera, "hub.pending_camera");
            for i in 0..MAX_PENDING_CAMERA_WAITERS {
                let (tx, rx) = oneshot::channel();
                pending.insert(
                    format!("pre-{i}"),
                    PendingCameraWaiter {
                        sender: tx,
                        generation: 3,
                        device: "esp32-on".into(),
                    },
                );
                guards.push(rx);
            }
        }
        let err = hub
            .request_camera_capture("esp32-on", 640, 12, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert_eq!(err, CameraCaptureError::TooManyPending);
    }

    #[test]
    fn strict_camera_frame_validation_matrix() {
        let valid_jpg = make_jpeg(0xC0, 640, 480, 64);
        let valid_b64 = base64::engine::general_purpose::STANDARD.encode(&valid_jpg);
        let res = validate_camera_frame(
            "cam-1",
            "esp32",
            "jpeg",
            640,
            480,
            Some(valid_b64.clone()),
            None,
            1234,
        )
        .unwrap();
        assert_eq!(res.width, 640);
        assert_eq!(res.height, 480);
        assert_eq!(res.jpeg_bytes, valid_jpg);

        // Device error string
        let err = validate_camera_frame(
            "cam-1",
            "esp32",
            "jpeg",
            0,
            0,
            None,
            Some("camera busy".into()),
            0,
        )
        .unwrap_err();
        assert_eq!(err, CameraCaptureError::DeviceFailed("camera busy".into()));

        // Wrong format
        let err = validate_camera_frame(
            "cam-1",
            "esp32",
            "png",
            640,
            480,
            Some(valid_b64.clone()),
            None,
            0,
        )
        .unwrap_err();
        assert!(matches!(err, CameraCaptureError::InvalidFrame(_)));

        // Missing/empty image_b64
        let err =
            validate_camera_frame("cam-1", "esp32", "jpeg", 640, 480, None, None, 0).unwrap_err();
        assert!(matches!(err, CameraCaptureError::InvalidFrame(_)));

        // Oversized base64 (> 128 KiB) rejected before decode
        let oversized_b64 = "A".repeat(CAMERA_MAX_B64_BYTES + 1);
        let err = validate_camera_frame(
            "cam-1",
            "esp32",
            "jpeg",
            640,
            480,
            Some(oversized_b64),
            None,
            0,
        )
        .unwrap_err();
        assert!(matches!(err, CameraCaptureError::InvalidFrame(m) if m.contains("131072")));

        // Invalid base64
        let err = validate_camera_frame(
            "cam-1",
            "esp32",
            "jpeg",
            640,
            480,
            Some("!!!not-base64!!!".into()),
            None,
            0,
        )
        .unwrap_err();
        assert!(matches!(err, CameraCaptureError::InvalidFrame(_)));

        // Progressive SOF2 JPEG rejected
        let sof2_b64 =
            base64::engine::general_purpose::STANDARD.encode(make_jpeg(0xC2, 640, 480, 32));
        let err =
            validate_camera_frame("cam-1", "esp32", "jpeg", 640, 480, Some(sof2_b64), None, 0)
                .unwrap_err();
        assert!(matches!(err, CameraCaptureError::InvalidFrame(m) if m.contains("SOF2")));

        // PNG masquerading as jpeg rejected
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(make_png(640, 480));
        let err = validate_camera_frame("cam-1", "esp32", "jpeg", 640, 480, Some(png_b64), None, 0)
            .unwrap_err();
        assert!(matches!(err, CameraCaptureError::InvalidFrame(_)));

        // Stuffed 0xFF 0x00 before SOS rejected
        let stuffed = vec![
            0xFF, 0xD8, 0xFF, 0x00, 0xFF, 0xC0, 0x00, 0x0B, 8, 0x01, 0xE0, 0x02, 0x80, 1, 1, 0x11,
            0, 0xFF, 0xDA, 0x00, 0x08, 1, 1, 0, 0, 63, 0, 0xFF, 0xD9,
        ];
        let stuffed_b64 = base64::engine::general_purpose::STANDARD.encode(stuffed);
        let err = validate_camera_frame(
            "cam-1",
            "esp32",
            "jpeg",
            640,
            480,
            Some(stuffed_b64),
            None,
            0,
        )
        .unwrap_err();
        assert!(matches!(err, CameraCaptureError::InvalidFrame(m) if m.contains("0xFF 0x00")));

        // Dimension mismatch (wire claims 320x240 while SOF0 is 640x480)
        let err = validate_camera_frame(
            "cam-1",
            "esp32",
            "jpeg",
            320,
            240,
            Some(valid_b64.clone()),
            None,
            0,
        )
        .unwrap_err();
        assert!(matches!(err, CameraCaptureError::InvalidFrame(m) if m.contains("do not match")));

        // Zero or oversized (> 2048) dimensions
        let err = validate_camera_frame("cam-1", "esp32", "jpeg", 0, 480, Some(valid_b64), None, 0)
            .unwrap_err();
        assert!(matches!(err, CameraCaptureError::InvalidFrame(_)));
        let big_dim_b64 =
            base64::engine::general_purpose::STANDARD.encode(make_jpeg(0xC0, 2049, 480, 16));
        let err = validate_camera_frame(
            "cam-1",
            "esp32",
            "jpeg",
            2049,
            480,
            Some(big_dim_b64),
            None,
            0,
        )
        .unwrap_err();
        assert!(matches!(err, CameraCaptureError::InvalidFrame(_)));
    }

    #[tokio::test]
    async fn tcp_gateway_roundtrip_and_no_image_b64_in_ring() {
        let hub = DeviceHub::new();
        let (mut reader, mut wr, srv) = connect_tcp_gateway(
            &hub,
            "esp32-gw",
            vec![descriptor("esp32-box", &[CAMERA_CAPABILITY])],
        )
        .await;

        let hub_req = hub.clone();
        let req_task = tokio::spawn(async move {
            hub_req
                .request_camera_capture("esp32-box", 640, 12, Duration::from_secs(2))
                .await
        });

        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let core_frame: CoreFrame = serde_json::from_str(&line).unwrap();
        let task_id = match core_frame {
            CoreFrame::CameraCapture {
                task_id,
                device,
                max_width,
                quality,
            } => {
                assert_eq!(device, "esp32-box");
                assert_eq!(max_width, 640);
                assert_eq!(quality, 12);
                task_id
            }
            other => panic!("expected CameraCapture, got {other:?}"),
        };

        let jpg = make_jpeg(0xC0, 640, 480, 64);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&jpg);
        let reply = GatewayFrame::CameraFrame {
            task_id: task_id.clone(),
            device: "esp32-box".into(),
            format: "jpeg".into(),
            width: 640,
            height: 480,
            image_b64: Some(b64.clone()),
            error: None,
            ts_ms: 4242,
        };
        let mut wire = serde_json::to_string(&reply).unwrap();
        wire.push('\n');
        wr.write_all(wire.as_bytes()).await.unwrap();

        let res = req_task.await.unwrap().unwrap();
        assert_eq!(res.task_id, task_id);
        assert_eq!(res.device, "esp32-box");
        assert_eq!(res.width, 640);
        assert_eq!(res.height, 480);
        assert_eq!(res.jpeg_bytes, jpg);
        assert_eq!(res.image_b64, b64);
        assert_eq!(res.ts_ms, 4242);

        // Pending map is empty and ring never logged raw base64.
        assert_eq!(
            crate::lock_or_recover(&hub.pending_camera, "hub.pending_camera").len(),
            0
        );
        let ring_json = {
            let st = hub.lock_state();
            serde_json::to_string(&st.ring).unwrap()
        };
        assert!(ring_json.contains("camera_frame"));
        assert!(!ring_json.contains(&b64));

        drop(wr);
        drop(reader);
        let _ = srv.await;
    }

    #[tokio::test]
    async fn fast_timeout_disconnect_and_future_cancel_clean_pending_map() {
        let hub = DeviceHub::new();
        let (mut reader, wr, srv) = connect_tcp_gateway(
            &hub,
            "esp32-gw",
            vec![descriptor("esp32-box", &[CAMERA_CAPABILITY])],
        )
        .await;

        // 1. Fast timeout (30 ms) cleans pending_camera
        let err = hub
            .request_camera_capture("esp32-box", 640, 12, Duration::from_millis(30))
            .await
            .unwrap_err();
        assert!(matches!(err, CameraCaptureError::Timeout(_)));
        assert_eq!(
            crate::lock_or_recover(&hub.pending_camera, "hub.pending_camera").len(),
            0
        );
        let mut drain = String::new();
        reader.read_line(&mut drain).await.unwrap();

        // 2. Dropping the request future mid-await cleans pending_camera via guard
        {
            let fut = hub.request_camera_capture("esp32-box", 640, 12, Duration::from_secs(5));
            tokio::select! {
                _ = fut => panic!("should not resolve"),
                _ = tokio::time::sleep(Duration::from_millis(15)) => {}
            }
        }
        assert_eq!(
            crate::lock_or_recover(&hub.pending_camera, "hub.pending_camera").len(),
            0
        );
        drain.clear();
        reader.read_line(&mut drain).await.unwrap();

        // 3. Link drop wakes waiter immediately without waiting for timeout
        let hub_req = hub.clone();
        let req_task = tokio::spawn(async move {
            hub_req
                .request_camera_capture("esp32-box", 640, 12, Duration::from_secs(8))
                .await
        });
        drain.clear();
        reader.read_line(&mut drain).await.unwrap();
        drop(wr);
        drop(reader);

        let err = tokio::time::timeout(Duration::from_secs(1), req_task)
            .await
            .expect("disconnect must wake waiter immediately")
            .unwrap()
            .unwrap_err();
        assert!(matches!(err, CameraCaptureError::Transport(_)));
        assert_eq!(
            crate::lock_or_recover(&hub.pending_camera, "hub.pending_camera").len(),
            0
        );
        let _ = srv.await;
    }

    #[tokio::test]
    async fn device_reclaim_retires_only_reclaimed_device_and_blocks_stale_generation() {
        let hub = DeviceHub::new();

        // Attach generation 1 owning TWO camera devices: cam-a and cam-b
        let (tx1, mut rx1) = outbound_channel();
        {
            let mut st = hub.lock_state();
            st.generation = 1;
            let mut owned = std::collections::HashSet::new();
            for dev in ["cam-a", "cam-b"] {
                owned.insert(dev.to_string());
                st.device_to_conn.insert(dev.to_string(), 1);
                st.devices.insert(
                    dev.to_string(),
                    crate::gateway::DeviceSlot {
                        descriptor: descriptor(dev, &[CAMERA_CAPABILITY]),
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
                        reserved_loopback: true,
                        reserved_authenticated: false,
                        last_unauth_lan: false,
                    },
                );
            }
            st.connections.insert(
                1,
                crate::gateway::ConnSlot {
                    gateway: "gw-1".into(),
                    gateway_version: None,
                    protocol_operating: 2,
                    peer_addr: Some("127.0.0.1:10001".parse().unwrap()),
                    local_addr: None,
                    authenticated: false,
                    devices: owned,
                    outbound: tx1,
                    retirement: None,
                },
            );
            // Generation 2 connection ready to reclaim cam-a via DeviceStatus
            let (tx2, _rx2) = outbound_channel();
            st.connections.insert(
                2,
                crate::gateway::ConnSlot {
                    gateway: "gw-2".into(),
                    gateway_version: None,
                    protocol_operating: 2,
                    peer_addr: Some("127.0.0.1:10002".parse().unwrap()),
                    local_addr: None,
                    authenticated: false,
                    devices: std::collections::HashSet::new(),
                    outbound: tx2,
                    retirement: None,
                },
            );
        }

        let hub_a = hub.clone();
        let task_a = tokio::spawn(async move {
            hub_a
                .request_camera_capture("cam-a", 640, 12, Duration::from_secs(5))
                .await
        });
        let hub_b = hub.clone();
        let task_b = tokio::spawn(async move {
            hub_b
                .request_camera_capture("cam-b", 640, 12, Duration::from_secs(5))
                .await
        });

        let frame_1 = rx1.recv().await.unwrap();
        let frame_2 = rx1.recv().await.unwrap();
        let task_b_id = match (&frame_1, &frame_2) {
            (
                CoreFrame::CameraCapture {
                    task_id, device, ..
                },
                _,
            ) if device == "cam-b" => task_id.clone(),
            (
                _,
                CoreFrame::CameraCapture {
                    task_id, device, ..
                },
            ) if device == "cam-b" => task_id.clone(),
            _ => panic!("expected camera captures for cam-a and cam-b"),
        };

        // Generation 2 reclaims cam-a via DeviceStatus (retire_old == false because cam-b remains on gen 1)
        hub.handle_frame(
            2,
            GatewayFrame::DeviceStatus {
                device: "cam-a".into(),
                online: true,
                reason: "reclaimed".into(),
                descriptor: Some(descriptor("cam-a", &[CAMERA_CAPABILITY])),
                northbound: None,
            },
        );

        // cam-a waiter fails immediately; cam-b waiter remains alive!
        let err_a = tokio::time::timeout(Duration::from_secs(1), task_a)
            .await
            .expect("cam-a waiter must retire immediately on reclaim")
            .unwrap()
            .unwrap_err();
        assert!(matches!(err_a, CameraCaptureError::Transport(_)));

        // A stale-generation (gen 2) CameraFrame must NOT resolve gen 1's cam-b waiter
        let jpg = make_jpeg(0xC0, 640, 480, 32);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&jpg);
        hub.resolve_camera_frame(
            2,
            task_b_id.clone(),
            "cam-b".into(),
            "jpeg".into(),
            640,
            480,
            Some(b64.clone()),
            None,
            100,
        );
        assert_eq!(
            crate::lock_or_recover(&hub.pending_camera, "hub.pending_camera").len(),
            1
        );

        // Valid gen 1 frame resolves cam-b waiter
        hub.handle_frame(
            1,
            GatewayFrame::CameraFrame {
                task_id: task_b_id,
                device: "cam-b".into(),
                format: "jpeg".into(),
                width: 640,
                height: 480,
                image_b64: Some(b64),
                error: None,
                ts_ms: 999,
            },
        );
        let res_b = task_b.await.unwrap().unwrap();
        assert_eq!(res_b.device, "cam-b");
        assert_eq!(res_b.jpeg_bytes, jpg);
    }

    #[tokio::test]
    async fn device_status_offline_retires_only_offline_device_waiters() {
        let hub = DeviceHub::new();

        let (tx1, mut rx1) = outbound_channel();
        {
            let mut st = hub.lock_state();
            st.generation = 1;
            for dev in ["cam-a", "cam-b"] {
                st.devices.insert(
                    dev.into(),
                    crate::gateway::DeviceSlot {
                        descriptor: descriptor(dev, &[CAMERA_CAPABILITY]),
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
                        config_blocks: std::collections::HashMap::new(),
                        active_kws_generation: None,
                        reserved_loopback: true,
                        reserved_authenticated: false,
                        last_unauth_lan: false,
                    },
                );
                st.device_to_conn.insert(dev.into(), 1);
            }
            let mut owned = std::collections::HashSet::new();
            owned.insert("cam-a".into());
            owned.insert("cam-b".into());
            st.connections.insert(
                1,
                crate::gateway::ConnSlot {
                    gateway: "gw-1".into(),
                    gateway_version: None,
                    protocol_operating: 2,
                    peer_addr: Some("127.0.0.1:10001".parse().unwrap()),
                    local_addr: None,
                    authenticated: false,
                    devices: owned,
                    outbound: tx1,
                    retirement: None,
                },
            );
        }

        // Part 1: DeviceStatus { online: false, descriptor: None }
        let hub_a = hub.clone();
        let task_a = tokio::spawn(async move {
            hub_a
                .request_camera_capture("cam-a", 640, 12, Duration::from_secs(5))
                .await
        });
        let hub_b = hub.clone();
        let task_b = tokio::spawn(async move {
            hub_b
                .request_camera_capture("cam-b", 640, 12, Duration::from_secs(5))
                .await
        });

        let frame_1 = rx1.recv().await.unwrap();
        let frame_2 = rx1.recv().await.unwrap();
        let task_b_id = match (&frame_1, &frame_2) {
            (
                CoreFrame::CameraCapture {
                    task_id, device, ..
                },
                _,
            ) if device == "cam-b" => task_id.clone(),
            (
                _,
                CoreFrame::CameraCapture {
                    task_id, device, ..
                },
            ) if device == "cam-b" => task_id.clone(),
            _ => panic!("expected camera captures for cam-a and cam-b"),
        };

        hub.handle_frame(
            1,
            GatewayFrame::DeviceStatus {
                device: "cam-a".into(),
                online: false,
                reason: "sensor_offline".into(),
                descriptor: None,
                northbound: None,
            },
        );

        let err_a = tokio::time::timeout(Duration::from_secs(1), task_a)
            .await
            .expect(
                "cam-a waiter must retire immediately on DeviceStatus offline (descriptor: None)",
            )
            .unwrap()
            .unwrap_err();
        assert!(matches!(err_a, CameraCaptureError::Transport(_)));
        assert!(!hub.device_online_with_cap("cam-a", CAMERA_CAPABILITY));
        assert!(hub.device_online_with_cap("cam-b", CAMERA_CAPABILITY));
        assert_eq!(
            crate::lock_or_recover(&hub.pending_camera, "hub.pending_camera").len(),
            1
        );

        // Part 2: Re-online cam-a and test DeviceStatus { online: false, descriptor: Some(...) }
        hub.handle_frame(
            1,
            GatewayFrame::DeviceStatus {
                device: "cam-a".into(),
                online: true,
                reason: "reattached".into(),
                descriptor: Some(descriptor("cam-a", &[CAMERA_CAPABILITY])),
                northbound: None,
            },
        );
        assert!(hub.device_online_with_cap("cam-a", CAMERA_CAPABILITY));

        let hub_a2 = hub.clone();
        let task_a2 = tokio::spawn(async move {
            hub_a2
                .request_camera_capture("cam-a", 640, 12, Duration::from_secs(5))
                .await
        });
        let _frame_a2 = rx1.recv().await.unwrap();
        assert_eq!(
            crate::lock_or_recover(&hub.pending_camera, "hub.pending_camera").len(),
            2
        );

        hub.handle_frame(
            1,
            GatewayFrame::DeviceStatus {
                device: "cam-a".into(),
                online: false,
                reason: "unplugged".into(),
                descriptor: Some(descriptor("cam-a", &[CAMERA_CAPABILITY])),
                northbound: None,
            },
        );

        let err_a2 = tokio::time::timeout(Duration::from_secs(1), task_a2)
            .await
            .expect(
                "cam-a waiter must retire immediately on DeviceStatus offline (descriptor: Some)",
            )
            .unwrap()
            .unwrap_err();
        assert!(matches!(err_a2, CameraCaptureError::Transport(_)));
        assert!(!hub.device_online_with_cap("cam-a", CAMERA_CAPABILITY));
        assert_eq!(
            crate::lock_or_recover(&hub.pending_camera, "hub.pending_camera").len(),
            1
        );

        // cam-b waiter on same generation resolves cleanly.
        let jpg = make_jpeg(0xC0, 640, 480, 32);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&jpg);
        hub.handle_frame(
            1,
            GatewayFrame::CameraFrame {
                task_id: task_b_id,
                device: "cam-b".into(),
                format: "jpeg".into(),
                width: 640,
                height: 480,
                image_b64: Some(b64),
                error: None,
                ts_ms: 1001,
            },
        );
        let res_b = task_b.await.unwrap().unwrap();
        assert_eq!(res_b.device, "cam-b");
        assert_eq!(res_b.jpeg_bytes, jpg);
        assert_eq!(
            crate::lock_or_recover(&hub.pending_camera, "hub.pending_camera").len(),
            0
        );
    }

    #[tokio::test]
    async fn device_status_reclaim_and_offline_in_same_frame_retires_both_old_and_new_waiters() {
        let hub = DeviceHub::new();
        let (tx1, mut rx1) = outbound_channel();
        let (tx2, _rx2) = outbound_channel();
        {
            let mut st = hub.lock_state();
            for (dev, gen_id) in [("cam-a", 1u64), ("cam-other", 2u64)] {
                st.devices.insert(
                    dev.into(),
                    crate::gateway::DeviceSlot {
                        descriptor: descriptor(dev, &[CAMERA_CAPABILITY]),
                        generation: gen_id,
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
                        config_blocks: std::collections::HashMap::new(),
                        active_kws_generation: None,
                        reserved_loopback: true,
                        reserved_authenticated: false,
                        last_unauth_lan: false,
                    },
                );
                st.device_to_conn.insert(dev.into(), gen_id);
            }
            for (gen_id, gw_name, dev_name, tx, port) in [
                (1u64, "gw-1", "cam-a", tx1, 10001u16),
                (2u64, "gw-2", "cam-other", tx2, 10002u16),
            ] {
                let mut owned = std::collections::HashSet::new();
                owned.insert(dev_name.into());
                st.connections.insert(
                    gen_id,
                    crate::gateway::ConnSlot {
                        gateway: gw_name.into(),
                        gateway_version: None,
                        protocol_operating: 2,
                        peer_addr: Some(format!("127.0.0.1:{port}").parse().unwrap()),
                        local_addr: None,
                        authenticated: false,
                        devices: owned,
                        outbound: tx,
                        retirement: None,
                    },
                );
            }
        }

        // Start a camera capture on old generation 1 for cam-a.
        let hub_old = hub.clone();
        let task_old = tokio::spawn(async move {
            hub_old
                .request_camera_capture("cam-a", 640, 12, Duration::from_secs(5))
                .await
        });
        let _frame_old = rx1.recv().await.unwrap();

        // 1. Pre-populate a second waiter on gen 2, verify handle_frame_locked pushes
        //    onto `post: &mut Vec<PostFrameAction>` (never overwriting earlier actions)
        //    and `PostFrameAction::execute_all` retires BOTH waiters in order.
        let (tx_new, rx_new) = tokio::sync::oneshot::channel();
        {
            let mut pending = crate::lock_or_recover(&hub.pending_camera, "hub.pending_camera");
            pending.insert(
                "cam-new-waiter".to_string(),
                PendingCameraWaiter {
                    generation: 2,
                    device: "cam-a".to_string(),
                    sender: tx_new,
                },
            );
            assert_eq!(pending.len(), 2);
        }

        let mut post = Vec::new();
        {
            let mut st = hub.lock_state();
            // First frame: gen 2 reclaims cam-a from gen 1 -> pushes RetireCameraConn(1).
            hub.handle_frame_locked(
                &mut st,
                2,
                GatewayFrame::DeviceStatus {
                    device: "cam-a".into(),
                    online: true,
                    reason: "reclaimed".into(),
                    descriptor: Some(descriptor("cam-a", &[CAMERA_CAPABILITY])),
                    northbound: None,
                },
                &mut post,
            );
            // Second action in the same Vec queue: gen 2 reports cam-a offline -> pushes
            // RetireCameraDevice { generation: 2, device: "cam-a" } without overwriting!
            hub.handle_frame_locked(
                &mut st,
                2,
                GatewayFrame::DeviceStatus {
                    device: "cam-a".into(),
                    online: false,
                    reason: "offline_after_reclaim".into(),
                    descriptor: None,
                    northbound: None,
                },
                &mut post,
            );
        }
        assert_eq!(
            post.len(),
            2,
            "multi-action PostFrameAction queue must preserve every pushed action without overwrite"
        );
        PostFrameAction::execute_all(post, &hub);

        let err_old = tokio::time::timeout(Duration::from_secs(1), task_old)
            .await
            .expect("old_gen camera waiter must be retired by queued RetireCameraConn")
            .unwrap()
            .unwrap_err();
        assert!(matches!(err_old, CameraCaptureError::Transport(_)));

        let res_new = tokio::time::timeout(Duration::from_secs(1), rx_new)
            .await
            .expect("new_gen camera waiter must also be retired by queued RetireCameraDevice");
        assert!(
            matches!(res_new, Err(_) | Ok(Err(CameraCaptureError::Transport(_)))),
            "retired waiter channel must close or return Transport error: {res_new:?}"
        );

        assert_eq!(
            crate::lock_or_recover(&hub.pending_camera, "hub.pending_camera").len(),
            0
        );
    }
}
