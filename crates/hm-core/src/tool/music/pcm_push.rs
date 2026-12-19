//! Direct decoded-PCM push entry point on [`MusicRuntime`] for external cast
//! receivers (e.g. `open-cast-rx` Sendspin v1).
//!
//! Decoded `pcm_s16le` frames flow directly from `CastSink::push_audio` into
//! the shared `DeviceHub` `media` pipeline (`PlayBegin` / 40 ms `PlayChunk` /
//! `PlayEnd`) with bounded `mpsc` backpressure, stereo-to-mono downmixing,
//! optional remote-link decimation, and full integration with wake-takeover /
//! barge-in pause/stop.
//!
//! Note on timing: `hm-core` gateway frames (`PlayBegin`/`PlayChunk`/`PlayEnd`)
//! do not yet carry scheduled `play_at_us` timestamps. This entry point
//! delivers low-latency direct playback plus bidirectional state/volume sync;
//! tight multi-room scheduled play-at-time sync is deferred until gateway
//! frames carry timestamps.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::sync::mpsc;

use super::decode::{select_media_decimation, PcmBlock, PcmDecimator};
use super::{
    remote_play_ahead_budget_secs, MediaSession, MediaState, MediaStateEventKind, MusicRuntime,
    RepeatMode, Source, Track, PLAY_AHEAD_SECS, PUSH_CHUNK_SECS, REMOTE_MEDIA_CONGESTION_WAIT_MS,
    REMOTE_MEDIA_QUEUE_HIGH_WATER,
};

/// Bounded channel capacity between `CastSink::push_audio` and the gateway PCM
/// pump (~32 × 40 ms = ~1.28 s of natural async backpressure).
const PCM_PUSH_CHANNEL_CAP: usize = 32;

/// Downmix interleaved signed 16-bit PCM (`1`..=`N` channels) to mono `i16`
/// without `i16` overflow.
#[must_use]
pub fn downmix_interleaved_to_mono(samples: &[i16], channels: u8) -> Vec<i16> {
    match channels {
        0 => Vec::new(),
        1 => samples.to_vec(),
        2 => samples
            .as_chunks::<2>()
            .0
            .iter()
            .map(|lr| ((i32::from(lr[0]) + i32::from(lr[1])) / 2) as i16)
            .collect(),
        ch => {
            let n = usize::from(ch);
            samples
                .chunks_exact(n)
                .map(|frame| {
                    let sum: i32 = frame.iter().map(|&s| i32::from(s)).sum();
                    (sum / n as i32) as i16
                })
                .collect()
        }
    }
}

/// Active decoded-PCM push handle attached to a live `MusicRuntime` `MediaSession`.
///
/// Dropping the handle closes the bounded PCM channel, letting the background
/// pump flush any remaining samples and emit `PlayEnd`. Calling [`Self::clear`]
/// immediately cancels and stops playback on the gateway.
pub struct PcmStreamHandle {
    tx: std::sync::Mutex<Option<mpsc::Sender<PcmBlock>>>,
    device: String,
    play_id: String,
    sample_rate_hz: u32,
    channels: u8,
    cancel: Arc<AtomicBool>,
    runtime: Arc<MusicRuntime>,
}

impl PcmStreamHandle {
    pub fn device(&self) -> &str {
        &self.device
    }

    pub fn play_id(&self) -> &str {
        &self.play_id
    }

    pub fn sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz
    }

    pub fn channels(&self) -> u8 {
        self.channels
    }

    /// True while this stream has not been cancelled/cleared and its gateway
    /// `play_id` is still active.
    pub fn is_active(&self) -> bool {
        let open = crate::lock_or_recover(&self.tx, "music.pcm_push.tx").is_some();
        open && !self.cancel.load(Ordering::SeqCst) && self.runtime.hub.play_active(&self.play_id)
    }

    /// Push interleaved `pcm_s16le` samples into the shared gateway pump with
    /// bounded async backpressure. Stereo / multi-channel audio is cleanly
    /// downmixed to mono before queueing.
    pub async fn push_interleaved(
        &self,
        sample_rate_hz: u32,
        channels: u8,
        samples: &[i16],
    ) -> Result<(), String> {
        if sample_rate_hz != self.sample_rate_hz {
            return Err(format!(
                "sample rate changed ({} -> {sample_rate_hz} Hz); restart stream",
                self.sample_rate_hz
            ));
        }
        if channels == 0 || channels > 8 {
            return Err(format!("invalid channel count {channels}"));
        }
        if !self.is_active() {
            return Err("pcm stream is no longer active".into());
        }
        let mono = downmix_interleaved_to_mono(samples, channels);
        if mono.is_empty() {
            return Ok(());
        }
        let tx = crate::lock_or_recover(&self.tx, "music.pcm_push.tx")
            .clone()
            .ok_or_else(|| "pcm stream closed".to_string())?;
        tx.send(PcmBlock {
            sample_rate: sample_rate_hz,
            pcm: mono,
        })
        .await
        .map_err(|_| "pcm stream consumer closed".into())
    }

    /// Update the live `MediaSession`'s track title/artist metadata (e.g. when
    /// `CastSink::on_metadata` arrives mid-stream).
    pub fn update_track_metadata(&self, title: Option<&str>, artist: Option<&str>) {
        let mut media = crate::lock_or_recover(&self.runtime.media, "music.media");
        if let Some(session) = media.get_mut(&self.device) {
            if session.play_id.as_deref() == Some(self.play_id.as_str()) {
                if let Some(track) = session.tracks.get_mut(session.index) {
                    if let Some(t) = title.map(str::trim).filter(|s| !s.is_empty()) {
                        track.title = t.to_owned();
                    }
                    if let Some(a) = artist.map(str::trim) {
                        track.artist = a.to_owned();
                    }
                }
            }
        }
    }

    /// Immediately cancel and flush this stream on the gateway (used on
    /// `CastSink::on_stream_clear` or session teardown).
    pub fn clear(&self, why: &str) {
        crate::lock_or_recover(&self.tx, "music.pcm_push.tx").take();
        self.cancel.store(true, Ordering::SeqCst);
        if self.runtime.hub.play_accepts_output(&self.play_id) {
            let _ = self.runtime.hub.stop(&self.play_id);
        }
        self.runtime.forget_with_kind_and_reason(
            &self.device,
            &self.play_id,
            MediaStateEventKind::Stopped,
            Some(why),
        );
    }

    /// Signal natural end-of-stream so the background pump drains buffered tail
    /// samples and emits `PlayEnd`.
    pub fn finish(&self) {
        crate::lock_or_recover(&self.tx, "music.pcm_push.tx").take();
    }

    /// Detach sender locally without stopping the gateway again (used when
    /// `MusicRuntime` itself already paused/stopped the gateway on voice barge-in).
    pub fn detach_local(&self) {
        crate::lock_or_recover(&self.tx, "music.pcm_push.tx").take();
        self.cancel.store(true, Ordering::SeqCst);
    }
}

impl Drop for PcmStreamHandle {
    fn drop(&mut self) {
        crate::lock_or_recover(&self.tx, "music.pcm_push.tx").take();
    }
}

impl MusicRuntime {
    /// Open a direct decoded-PCM `media` playback session on `device` through
    /// the shared gateway stream (`PlayBegin` / 40 ms `PlayChunk` / `PlayEnd`).
    #[allow(clippy::too_many_arguments)]
    pub fn start_pcm_stream(
        self: &Arc<Self>,
        device: String,
        source: Source,
        stream_ref: String,
        title: String,
        artist: String,
        sample_rate_hz: u32,
        channels: u8,
    ) -> Result<PcmStreamHandle, (String, String)> {
        if !(8_000..=192_000).contains(&sample_rate_hz) {
            return Err((
                "PCM_INVALID_RATE".into(),
                format!("unsupported sample_rate_hz {sample_rate_hz}"),
            ));
        }
        if channels == 0 || channels > 8 {
            return Err((
                "PCM_INVALID_CHANNELS".into(),
                format!("unsupported channels {channels}"),
            ));
        }

        let is_loopback = self.hub.device_is_loopback(&device);
        let compact_link = !is_loopback && self.hub.device_prefers_compact_media(&device);
        let (decimate_factor, rate) = select_media_decimation(sample_rate_hz, compact_link);

        let cancel = Arc::new(AtomicBool::new(false));
        self.register_control(&device, cancel.clone());

        let track = Track {
            source,
            id: stream_ref.clone(),
            title: if title.trim().is_empty() {
                "Sendspin Audio".into()
            } else {
                title.trim().to_owned()
            },
            artist: artist.trim().to_owned(),
            binding: format!("{}:{}", source.as_str(), device),
        };
        let label = if track.artist.is_empty() {
            track.title.clone()
        } else {
            format!("{} — {}", track.title, track.artist)
        };

        let lifecycle_events = self.hub.subscribe_control();
        let (_ticket, play_id) = {
            let _controls = crate::lock_or_recover(&self.controls, "music.controls");
            let mut media = crate::lock_or_recover(&self.media, "music.media");
            let ticket = self
                .hub
                .play_begin_ref(
                    &device,
                    "media",
                    rate,
                    Some(label),
                    Some(format!("music:{}:{}", source.as_str(), stream_ref)),
                )
                .map_err(|e| ("PLAY_FAILED".to_string(), e))?;
            let play_id = ticket.play_id.clone();
            let now = crate::id::now_ms();
            media.insert(
                device.clone(),
                MediaSession {
                    tracks: vec![track.clone()],
                    index: 0,
                    state: MediaState::Playing,
                    position_ms: 0,
                    play_id: Some(play_id.clone()),
                    started_ms: now,
                    base_ms: 0,
                    updated_ms: now,
                    repeat: RepeatMode::Off,
                },
            );
            self.bump_media_epoch(&device);
            crate::lock_or_recover(&self.takeover_pauses, "music.takeover_pauses").remove(&device);
            self.register_playback(&device, &play_id);
            (ticket, play_id)
        };

        let stream_ended = Arc::new(AtomicBool::new(false));
        self.supervise_playback(
            device.clone(),
            play_id.clone(),
            lifecycle_events,
            cancel.clone(),
            stream_ended.clone(),
        );
        self.note(
            "music_play_start",
            json!({
                "device": device,
                "play_id": play_id,
                "source": source.as_str(),
                "id": stream_ref,
                "title": track.title,
                "sample_rate": rate,
                "native_sample_rate": sample_rate_hz,
                "input_channels": channels,
                "compact_link": compact_link,
                "pcm_push": true,
            }),
        );
        self.emit_media_state_with_reason(&device, source, MediaStateEventKind::Started, None);

        let (tx, rx) = mpsc::channel::<PcmBlock>(PCM_PUSH_CHANNEL_CAP);
        {
            let rt = self.clone();
            let dev = device.clone();
            let pid = play_id.clone();
            let cancel_pump = cancel.clone();
            tokio::spawn(async move {
                rt.pump_pcm_push(
                    dev,
                    pid,
                    rate,
                    decimate_factor,
                    is_loopback,
                    rx,
                    cancel_pump,
                    stream_ended,
                )
                .await;
            });
        }

        Ok(PcmStreamHandle {
            tx: std::sync::Mutex::new(Some(tx)),
            device,
            play_id,
            sample_rate_hz,
            channels,
            cancel,
            runtime: self.clone(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn pump_pcm_push(
        self: Arc<Self>,
        device: String,
        play_id: String,
        rate: u32,
        decimate_factor: usize,
        is_loopback: bool,
        mut rx: mpsc::Receiver<PcmBlock>,
        cancel: Arc<AtomicBool>,
        stream_ended: Arc<AtomicBool>,
    ) {
        let chunk_samples = ((rate as f64 * PUSH_CHUNK_SECS) as usize).max(320);
        let started = std::time::Instant::now();
        let mut pushed: u64 = 0;
        let mut seq: u64 = 0;
        let mut pending: Vec<i16> = Vec::with_capacity(chunk_samples * 2);
        let mut decimator = PcmDecimator::new(decimate_factor);
        let mut decimated: Vec<i16> = Vec::new();
        let mut backpressure_since: Option<std::time::Instant> = None;

        let play_ahead_budget = |elapsed_secs: f64| {
            if is_loopback {
                PLAY_AHEAD_SECS
            } else {
                remote_play_ahead_budget_secs(elapsed_secs)
            }
        };
        let total_ms = |samples: u64| samples.saturating_mul(1_000) / u64::from(rate.max(1));

        loop {
            let cancelled = cancel.load(Ordering::SeqCst);
            if cancelled || !self.hub.play_active(&play_id) {
                drop(rx);
                if cancelled {
                    if self.hub.play_accepts_output(&play_id) {
                        let _ = self.hub.stop(&play_id);
                    }
                } else {
                    let _ = self.hub.play_end(&play_id);
                }
                self.forget(&device, &play_id);
                return;
            }

            let step = tokio::select! {
                biased;
                maybe_block = rx.recv() => Some(maybe_block),
                _ = tokio::time::sleep(Duration::from_millis(100)) => None,
            };

            match step {
                None => continue,
                Some(Some(PcmBlock { pcm, .. })) => {
                    decimated.clear();
                    decimator.push_into(&pcm, &mut decimated);
                    if !decimated.is_empty() {
                        pending.extend_from_slice(&decimated);
                    }
                }
                Some(None) => {
                    decimated.clear();
                    decimator.flush_into(&mut decimated);
                    if !decimated.is_empty() {
                        pending.extend_from_slice(&decimated);
                    }
                    while !pending.is_empty() {
                        if cancel.load(Ordering::SeqCst) || !self.hub.play_active(&play_id) {
                            break;
                        }
                        if !is_loopback
                            && self.hub.device_media_queue_depth(&device)
                                >= REMOTE_MEDIA_QUEUE_HIGH_WATER
                        {
                            let since =
                                *backpressure_since.get_or_insert_with(std::time::Instant::now);
                            if since.elapsed()
                                >= Duration::from_millis(REMOTE_MEDIA_CONGESTION_WAIT_MS)
                            {
                                self.hub.mark_device_media_congested(&device);
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                        backpressure_since = None;
                        let elapsed_secs = started.elapsed().as_secs_f64();
                        let ahead = pushed as f64 / f64::from(rate) - elapsed_secs;
                        if ahead > play_ahead_budget(elapsed_secs) {
                            tokio::time::sleep(Duration::from_millis(40)).await;
                            continue;
                        }
                        let take = pending.len().min(chunk_samples);
                        let chunk: Vec<i16> = pending.drain(..take).collect();
                        if self.push(&play_id, &mut seq, &chunk).is_err() {
                            self.forget(&device, &play_id);
                            return;
                        }
                        pushed += chunk.len() as u64;
                        self.record_progress(&device, &play_id, total_ms(pushed));
                    }

                    let cancelled = cancel.load(Ordering::SeqCst);
                    if cancelled || !self.hub.play_active(&play_id) {
                        if cancelled && self.hub.play_accepts_output(&play_id) {
                            let _ = self.hub.stop(&play_id);
                        }
                        self.forget(&device, &play_id);
                        return;
                    }
                    if self.hub.play_end(&play_id).is_ok() {
                        stream_ended.store(true, Ordering::SeqCst);
                        self.note(
                            "music_play_finished",
                            json!({
                                "device": device,
                                "play_id": play_id,
                                "sent_ms": total_ms(pushed),
                                "pcm_push": true,
                            }),
                        );
                    } else {
                        self.forget(&device, &play_id);
                    }
                    return;
                }
            }

            while pending.len() >= chunk_samples {
                if cancel.load(Ordering::SeqCst) || !self.hub.play_active(&play_id) {
                    break;
                }
                if !is_loopback
                    && self.hub.device_media_queue_depth(&device) >= REMOTE_MEDIA_QUEUE_HIGH_WATER
                {
                    let since = *backpressure_since.get_or_insert_with(std::time::Instant::now);
                    if since.elapsed() >= Duration::from_millis(REMOTE_MEDIA_CONGESTION_WAIT_MS) {
                        self.hub.mark_device_media_congested(&device);
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
                backpressure_since = None;
                let elapsed_secs = started.elapsed().as_secs_f64();
                let ahead = pushed as f64 / f64::from(rate) - elapsed_secs;
                if ahead > play_ahead_budget(elapsed_secs) {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    continue;
                }
                let chunk: Vec<i16> = pending.drain(..chunk_samples).collect();
                if self.push(&play_id, &mut seq, &chunk).is_err() {
                    self.forget(&device, &play_id);
                    return;
                }
                pushed += chunk.len() as u64;
                self.record_progress(&device, &play_id, total_ms(pushed));
            }
        }
    }
}
