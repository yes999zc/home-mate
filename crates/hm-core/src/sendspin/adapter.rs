//! `open_cast_rx::CastSink` adapter bridging Sendspin v1 decoded PCM, remote
//! volume/mute, metadata, and clock-sync telemetry to `hm-core`'s shared
//! [`MusicRuntime`] and [`VoicePipeline`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use open_cast_rx::{
    AudioStreamPacket, BoxFuture, CastClockAnchor, CastError, CastMetadata, CastProtocolKind,
    CastSink, CastStateFeedback, CastTimeSyncSample, HostLifecycleEvent, MonotonicClock,
    PauseReason, StdMonotonicClock, StopReason,
};
use serde::Serialize;

use crate::config::ConfigService;
use crate::tool::music::{MusicRuntime, PcmStreamHandle, Source};
use crate::voice::{VoicePipeline, VOLUME_CAP};

/// Snapshot of the latest Sendspin 2D Kalman clock-sync sample reported by
/// `open-cast-rx` (`CastSink::on_time_sync`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SendspinTimeSyncSnapshot {
    pub synced: bool,
    pub offset_us: i64,
    pub uncertainty_us: u64,
    pub rtt_us: u64,
}

/// Live telemetry owned by an active [`HmSendspinSink`].
#[derive(Debug, Clone, Default)]
pub struct SendspinTelemetry {
    pub connected: bool,
    pub peer_name: String,
    pub current_title: String,
    pub current_artist: String,
    pub volume_pct: u8,
    pub muted: bool,
    pub time_sync: Option<SendspinTimeSyncSnapshot>,
    pub last_error: Option<String>,
}

struct ActiveStream {
    stream_id: u64,
    handle: Arc<PcmStreamHandle>,
}

/// Thin host adapter implementing `open_cast_rx::CastSink` on top of
/// `MusicRuntime::start_pcm_stream` + `VoicePipeline::set_volume`.
pub struct HmSendspinSink {
    device: String,
    music: Arc<MusicRuntime>,
    voice: Arc<VoicePipeline>,
    feedback: CastStateFeedback,
    clock: Arc<StdMonotonicClock>,
    stream: Mutex<Option<ActiveStream>>,
    local_paused: AtomicBool,
    telemetry: Mutex<SendspinTelemetry>,
}

impl HmSendspinSink {
    pub fn new(
        device: String,
        music: Arc<MusicRuntime>,
        voice: Arc<VoicePipeline>,
        feedback: CastStateFeedback,
        clock: Arc<StdMonotonicClock>,
        initial_volume_pct: u8,
        initial_muted: bool,
    ) -> Self {
        let cap_pct = Self::effective_volume_cap_pct(&music.store, &device);
        let clamped_vol = initial_volume_pct.min(cap_pct);
        Self {
            device,
            music,
            voice,
            feedback,
            clock,
            stream: Mutex::new(None),
            local_paused: AtomicBool::new(false),
            telemetry: Mutex::new(SendspinTelemetry {
                volume_pct: clamped_vol,
                muted: initial_muted,
                ..Default::default()
            }),
        }
    }

    pub fn device(&self) -> &str {
        &self.device
    }

    pub fn telemetry(&self) -> SendspinTelemetry {
        crate::lock_or_recover(&self.telemetry, "sendspin.telemetry").clone()
    }

    /// Per-unit effective volume cap in `0..=100` (clamped by both the unit's
    /// acoustic profile `volume_cap` and `voice::VOLUME_CAP = 0.90`).
    fn effective_volume_cap_pct(store: &Arc<crate::store::Store>, device: &str) -> u8 {
        let unit_cap = ConfigService::new(store.clone())
            .unit_acoustic_profile(device)
            .map(|p| p.volume_cap)
            .unwrap_or(VOLUME_CAP);
        let effective = if unit_cap.is_finite() {
            unit_cap.clamp(0.0, VOLUME_CAP)
        } else {
            VOLUME_CAP
        };
        (effective * 100.0).round().clamp(0.0, 100.0) as u8
    }

    /// Defense-in-depth teardown helper (per `docs/HOME_MATE_REUSE.md`): if a
    /// caller ever force-aborts the receiver task after shutdown grace expires,
    /// ensure `connected = false` and any active PCM stream is cleared.
    pub fn force_disconnected(&self, reason: &str) {
        let prev = crate::lock_or_recover(&self.stream, "sendspin.stream").take();
        if let Some(active) = prev {
            active.handle.clear("sendspin_shutdown");
        }
        let mut t = crate::lock_or_recover(&self.telemetry, "sendspin.telemetry");
        t.connected = false;
        if !reason.is_empty() {
            t.last_error = Some(reason.to_owned());
        }
    }

    /// Publish a local/physical/voice volume change to `open-cast-rx` via the
    /// non-blocking `watch` channel (never blocks ordered lifecycle events).
    pub fn on_local_volume_changed(&self, linear_value: f64) {
        let cap_pct = Self::effective_volume_cap_pct(&self.music.store, &self.device);
        let pct = ((linear_value.clamp(0.0, 1.0) * 100.0).round() as u8).min(cap_pct);
        let (report_vol, report_muted) = {
            let mut t = crate::lock_or_recover(&self.telemetry, "sendspin.telemetry");
            if t.muted && pct == 0 {
                // Muted hardware readback (0.0): keep unmuted target level intact.
                (t.volume_pct, true)
            } else {
                t.volume_pct = pct;
                if pct > 0 {
                    t.muted = false;
                }
                (t.volume_pct, t.muted)
            }
        };
        if (report_vol, report_muted) != self.feedback.current_volume() {
            self.feedback.report_volume(report_vol, report_muted);
        }
    }

    /// Forward a host-initiated pause (e.g. wake-word takeover or voice pause)
    /// to `open-cast-rx` via `CastStateFeedback`.
    pub fn on_local_paused(&self, reason: PauseReason) {
        self.local_paused.store(true, Ordering::SeqCst);
        let prev = crate::lock_or_recover(&self.stream, "sendspin.stream").take();
        if let Some(active) = prev {
            active.handle.detach_local();
        }
        let _ = self
            .feedback
            .try_send_lifecycle(HostLifecycleEvent::LocalPaused {
                reason,
                at_local_us: self.clock.now_us(),
            });
    }

    /// Forward a host-initiated resume (e.g. post-wake auto-resume or voice
    /// resume) to `open-cast-rx` via `CastStateFeedback`.
    pub fn on_local_resumed(&self) {
        self.local_paused.store(false, Ordering::SeqCst);
        let _ = self
            .feedback
            .try_send_lifecycle(HostLifecycleEvent::LocalResumed {
                at_local_us: self.clock.now_us(),
            });
    }

    /// Forward a host-initiated stop (e.g. tier-1 human `retreat` or voice
    /// preemption) to `open-cast-rx` via `CastStateFeedback`.
    pub fn on_local_stopped(&self, reason: StopReason) {
        self.local_paused.store(true, Ordering::SeqCst);
        let prev = crate::lock_or_recover(&self.stream, "sendspin.stream").take();
        if let Some(active) = prev {
            active.handle.detach_local();
        }
        let _ = self
            .feedback
            .try_send_lifecycle(HostLifecycleEvent::LocalStopped {
                reason,
                at_local_us: self.clock.now_us(),
            });
    }

    fn open_stream(
        &self,
        stream_id: u64,
        sample_rate_hz: u32,
        channels: u8,
    ) -> Result<Arc<PcmStreamHandle>, CastError> {
        let (title, artist) = {
            let t = crate::lock_or_recover(&self.telemetry, "sendspin.telemetry");
            (t.current_title.clone(), t.current_artist.clone())
        };
        let handle = self
            .music
            .start_pcm_stream(
                self.device.clone(),
                Source::Sendspin,
                format!("sendspin-{stream_id}"),
                title,
                artist,
                sample_rate_hz,
                channels,
            )
            .map_err(|(code, msg)| {
                let err_msg = format!("{code}: {msg}");
                crate::lock_or_recover(&self.telemetry, "sendspin.telemetry").last_error =
                    Some(err_msg.clone());
                CastError::Sink(err_msg)
            })?;
        let arc = Arc::new(handle);
        let prev = crate::lock_or_recover(&self.stream, "sendspin.stream").replace(ActiveStream {
            stream_id,
            handle: arc.clone(),
        });
        if let Some(old) = prev {
            old.handle.clear("sendspin_restart");
        }
        Ok(arc)
    }
}

impl CastSink for HmSendspinSink {
    fn on_stream_start<'a>(
        &'a self,
        _protocol: CastProtocolKind,
        stream_id: u64,
        sample_rate_hz: u32,
        channels: u8,
        _initial_anchor: Option<CastClockAnchor>,
    ) -> BoxFuture<'a, Result<(), CastError>> {
        Box::pin(async move {
            self.local_paused.store(false, Ordering::SeqCst);
            let _ = self.open_stream(stream_id, sample_rate_hz, channels)?;
            Ok(())
        })
    }

    fn push_audio<'a>(&'a self, packet: AudioStreamPacket) -> BoxFuture<'a, Result<(), CastError>> {
        Box::pin(async move {
            // While locally paused/stopped by voice takeover or retreat, absorb
            // any trailing in-flight packets before the server processes our
            // `client/command` pause/stop so the WebSocket session stays alive.
            if self.local_paused.load(Ordering::SeqCst) {
                return Ok(());
            }

            let existing = {
                let g = crate::lock_or_recover(&self.stream, "sendspin.stream");
                g.as_ref()
                    .filter(|s| {
                        s.stream_id == packet.stream_id
                            && s.handle.sample_rate_hz() == packet.sample_rate_hz
                            && s.handle.is_active()
                    })
                    .map(|s| s.handle.clone())
            };

            let handle = match existing {
                Some(h) => h,
                None => {
                    self.open_stream(packet.stream_id, packet.sample_rate_hz, packet.channels)?
                }
            };

            if let Err(err) = handle
                .push_interleaved(packet.sample_rate_hz, packet.channels, &packet.samples)
                .await
            {
                // If voice paused/stopped us concurrently while `push_interleaved`
                // was awaiting backpressure, swallow the race cleanly.
                if self.local_paused.load(Ordering::SeqCst) {
                    return Ok(());
                }
                return Err(CastError::Sink(err));
            }
            if packet.end_of_stream {
                handle.finish();
            }
            Ok(())
        })
    }

    fn on_stream_clear<'a>(
        &'a self,
        stream_id: u64,
        _from_local_us: Option<u64>,
    ) -> BoxFuture<'a, Result<(), CastError>> {
        Box::pin(async move {
            let prev = {
                let mut g = crate::lock_or_recover(&self.stream, "sendspin.stream");
                if g.as_ref().is_some_and(|s| s.stream_id == stream_id) {
                    g.take()
                } else {
                    None
                }
            };
            if let Some(active) = prev {
                active.handle.clear("sendspin_clear");
            }
            Ok(())
        })
    }

    fn on_stream_end<'a>(&'a self, stream_id: u64) -> BoxFuture<'a, Result<(), CastError>> {
        Box::pin(async move {
            let prev = {
                let mut g = crate::lock_or_recover(&self.stream, "sendspin.stream");
                if g.as_ref().is_some_and(|s| s.stream_id == stream_id) {
                    g.take()
                } else {
                    None
                }
            };
            if let Some(active) = prev {
                active.handle.finish();
            }
            Ok(())
        })
    }

    fn on_remote_volume<'a>(
        &'a self,
        volume_percent: Option<u8>,
        muted: Option<bool>,
    ) -> BoxFuture<'a, Result<(u8, bool), CastError>> {
        Box::pin(async move {
            let cap_pct = Self::effective_volume_cap_pct(&self.music.store, &self.device);
            let (cur_vol, cur_muted) = {
                let t = crate::lock_or_recover(&self.telemetry, "sendspin.telemetry");
                (t.volume_pct, t.muted)
            };

            // Normative Sendspin contract: volume and mute are orthogonal —
            // changing volume NEVER alters mute state.
            let target_muted = muted.unwrap_or(cur_muted);
            let requested_vol = volume_percent.map(|v| v.min(cap_pct)).unwrap_or(cur_vol);

            let applied_vol_pct = if target_muted {
                // When muted (or transitioning to muted), mute hardware output
                // while preserving the clamped unmuted level for future unmute.
                if muted == Some(true) || !cur_muted {
                    self.voice
                        .set_volume(&self.device, 0.0)
                        .map_err(|e| CastError::Sink(format!("mute failed: {e}")))?;
                }
                requested_vol
            } else {
                let linear = f64::from(requested_vol) / 100.0;
                let applied = self
                    .voice
                    .set_volume(&self.device, linear)
                    .map_err(|e| CastError::Sink(format!("volume_set failed: {e}")))?;
                let actual = applied["value"].as_f64().unwrap_or(linear);
                (actual * 100.0).round().clamp(0.0, f64::from(cap_pct)) as u8
            };

            {
                let mut t = crate::lock_or_recover(&self.telemetry, "sendspin.telemetry");
                t.volume_pct = applied_vol_pct;
                t.muted = target_muted;
            }
            Ok((applied_vol_pct, target_muted))
        })
    }

    fn on_metadata<'a>(&'a self, meta: CastMetadata) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let title = meta.title.unwrap_or_default();
            let artist = meta.artist.unwrap_or_default();
            {
                let mut t = crate::lock_or_recover(&self.telemetry, "sendspin.telemetry");
                t.current_title = title.clone();
                t.current_artist = artist.clone();
            }
            let handle = crate::lock_or_recover(&self.stream, "sendspin.stream")
                .as_ref()
                .map(|s| s.handle.clone());
            if let Some(h) = handle {
                h.update_track_metadata(Some(&title), Some(&artist));
            }
        })
    }

    fn on_session_connected<'a>(
        &'a self,
        _protocol: CastProtocolKind,
        peer_name: &'a str,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let mut t = crate::lock_or_recover(&self.telemetry, "sendspin.telemetry");
            t.connected = true;
            t.peer_name = peer_name.to_owned();
            t.last_error = None;
        })
    }

    fn on_session_disconnected<'a>(
        &'a self,
        _protocol: CastProtocolKind,
        reason: &'a str,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let prev = crate::lock_or_recover(&self.stream, "sendspin.stream").take();
            if let Some(active) = prev {
                active.handle.clear("sendspin_disconnected");
            }
            let mut t = crate::lock_or_recover(&self.telemetry, "sendspin.telemetry");
            t.connected = false;
            t.peer_name.clear();
            t.time_sync = None;
            if reason != "shutdown" && reason != "cancelled" {
                t.last_error = Some(reason.to_owned());
            }
        })
    }

    fn on_time_sync<'a>(&'a self, sample: CastTimeSyncSample) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let mut t = crate::lock_or_recover(&self.telemetry, "sendspin.telemetry");
            t.time_sync = Some(SendspinTimeSyncSnapshot {
                synced: sample.synced,
                offset_us: sample.offset_us,
                uncertainty_us: sample.uncertainty_us,
                rtt_us: sample.rtt_us,
            });
        })
    }
}
