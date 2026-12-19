//! The media session: the queue, the play position and the device handshake.
//!
//! A session outlives one `play` call — the queue and the position survive a
//! pause, so 「继续」 plays the same song from the same place and 「下一首」 never
//! re-searches. `start` returns as soon as the DEVICE confirms the audio began;
//! the pump then streams at a bounded lead in the background, and any stop
//! (device, tool, cancel flag) releases the decoder.

use serde_json::{json, Value};
use std::sync::{Arc, Weak};
use std::time::Duration;

use crate::gateway::{PlayTicket, StopOutcome, StopSubmission};
use crate::tool::{Evidence, ToolCtx};

use super::decode::{
    select_media_decimation, spawn_decoder_with_hint, DecoderCancel, PcmBlock, PcmDecimator,
    StreamStop,
};
use super::{
    describe, next_story_index, remote_play_ahead_budget_secs, MediaSession, MediaState,
    MediaStateEventKind, MusicError, MusicRuntime, RepeatMode, Source, Track, MEDIA_SESSION_TTL_MS,
    PLAY_AHEAD_SECS, PUSH_CHUNK_SECS, REMOTE_MEDIA_CONGESTION_WAIT_MS,
    REMOTE_MEDIA_QUEUE_HIGH_WATER, STORY_ADVANCE_GAP_MS, STORY_PERSIST_TTL_MS, STORY_PROGRESS_KEY,
};

/// A decoded-PCM gap shorter than this is normal cadence (packet size, decoder
/// frame boundaries), not a hole a listener can hear.
pub(crate) const PLAYBACK_GAP_MIN_MS: u64 = 300;
/// Push lead under this share of the play-ahead budget the pump is allowed to
/// hold counts as low, once the play has reached a healthy lead: a remote
/// speaker starts at a 0.65 s budget, so a fixed threshold would flag every
/// start. A collapse is only meaningful after a recovery.
pub(crate) const PLAYBACK_LOW_LEAD_SHARE: f64 = 0.25;
/// Per-gap events stop after this many in one session; the counters keep going.
const PLAYBACK_GAP_EVENTS_MAX: u32 = 5;
/// Target startup jitter cushion (seconds of output PCM) pre-accumulated
/// before pushing chunk 0 for live radio streams (`Source::Radio`) so upstream
/// burst intervals (~490 ms) do not immediately starve playback after start.
pub(crate) const LIVE_JITTER_PREBUFFER_SECS: f64 = 1.6;
/// Hard wall-clock cap on live startup jitter pre-buffering so a slow source
/// never stalls startup or threatens the 8 s device-streaming budget.
pub(crate) const LIVE_JITTER_PREBUFFER_MAX_WAIT_MS: u64 = 2_000;

/// Contract v0.33: the playback-health counters one pump accumulates over a
/// media session. They ride on every terminal event of that session, so a later
/// "it stopped by itself" / "it stuttered" can be read off the record alone:
/// a source that stopped delivering shows as gaps and a falling lead, while a
/// session that ended with none of them was stopped by someone's decision.
#[derive(Default)]
pub(crate) struct PlayHealth {
    /// Decoded-PCM gaps of at least `PLAYBACK_GAP_MIN_MS` while the play was live.
    source_gaps: u32,
    /// Longest of those gaps.
    max_gap_ms: u64,
    /// Smallest push lead seen once the play had reached a healthy lead.
    min_lead_ms: Option<f64>,
    /// Episodes in which a healthy lead collapsed under the low-lead share.
    lead_low_episodes: u32,
    reached_healthy_lead: bool,
    in_low_lead: bool,
}

impl PlayHealth {
    /// A chunk went out while `ahead_secs` of audio stood between the speaker
    /// and this core's wall clock, under a budget of `budget_secs`. Returns true
    /// when a low-lead episode began.
    fn pushed(&mut self, ahead_secs: f64, budget_secs: f64) -> bool {
        let lead_ms = ahead_secs * 1000.0;
        if lead_ms >= budget_secs * PLAYBACK_LOW_LEAD_SHARE * 1000.0 {
            self.reached_healthy_lead = true;
            self.in_low_lead = false;
            return false;
        }
        if !self.reached_healthy_lead {
            return false;
        }
        self.min_lead_ms = Some(self.min_lead_ms.map_or(lead_ms, |min| min.min(lead_ms)));
        let began = !self.in_low_lead;
        self.in_low_lead = true;
        if began {
            self.lead_low_episodes += 1;
        }
        began
    }

    /// The decoder delivered nothing for `gap_ms`. Returns true when the gap is
    /// long enough to be heard.
    fn gapped(&mut self, gap_ms: u64) -> bool {
        self.max_gap_ms = self.max_gap_ms.max(gap_ms);
        if gap_ms >= PLAYBACK_GAP_MIN_MS {
            self.source_gaps += 1;
            return true;
        }
        false
    }
}

/// The `playback_health` object every terminal event of a play carries: what
/// the decoder/source did and what this core observed while feeding the device.
fn playback_health(stream_stop: &StreamStop, health: &PlayHealth) -> Value {
    json!({
        "source_errored": stream_stop.errored(),
        "stream_end": stream_stop.detail(),
        "source_gaps": health.source_gaps,
        "max_gap_ms": health.max_gap_ms,
        "min_lead_ms": health.min_lead_ms,
        "lead_low_episodes": health.lead_low_episodes,
    })
}

/// `extra` (identity and cause) with the playback-health record added under
/// `playback_health`.
fn with_health(extra: Value, stream_stop: &StreamStop, health: &PlayHealth) -> Value {
    let mut event = extra;
    if let Some(event) = event.as_object_mut() {
        event.insert(
            "playback_health".to_string(),
            playback_health(stream_stop, health),
        );
    }
    event
}

/// Pure repeat decision for natural end-of-track transitions (music only).
pub(crate) fn next_repeat_index(session: &MediaSession) -> Option<usize> {
    let track = session.current()?;
    if !matches!(track.source, Source::Library | Source::Online) {
        return None;
    }
    match session.repeat {
        RepeatMode::Off => None,
        RepeatMode::One => Some(session.index),
        RepeatMode::All => {
            (!session.tracks.is_empty()).then(|| (session.index + 1) % session.tracks.len())
        }
    }
}

impl MusicRuntime {
    /// Upper bound on how long a `wake_takeover` / `pause_now` stop receipt may
    /// remain in flight on `DeviceHub` (`pause_now` settles within 2 s).
    pub const MEDIA_PAUSE_FLUSH_WINDOW_MS: u64 = 3_000;

    fn media_epoch(&self, device: &str) -> u64 {
        crate::lock_or_recover(&self.media_epochs, "music.media_epochs")
            .get(device)
            .copied()
            .unwrap_or(0)
    }

    pub(super) fn bump_media_epoch(&self, device: &str) -> u64 {
        let mut epochs = crate::lock_or_recover(&self.media_epochs, "music.media_epochs");
        let slot = epochs.entry(device.to_string()).or_insert(0);
        *slot += 1;
        *slot
    }

    /// Open the streamed play, start the background decoder/pusher, and wait
    /// for the device's confirmation. Returns as soon as the DEVICE says the
    /// audio started — a song must not hold the turn open for four minutes.
    pub(super) async fn start(
        self: &Arc<Self>,
        device: String,
        tracks: Vec<Track>,
        index: usize,
        start_ms: u64,
        resp: reqwest::Response,
        ctx: &ToolCtx,
    ) -> Result<(String, Evidence, String), (String, String)> {
        self.start_with_repeat(device, tracks, index, start_ms, resp, ctx, RepeatMode::Off)
            .await
    }

    pub(super) async fn start_with_repeat(
        self: &Arc<Self>,
        device: String,
        tracks: Vec<Track>,
        index: usize,
        start_ms: u64,
        resp: reqwest::Response,
        ctx: &ToolCtx,
        repeat: RepeatMode,
    ) -> Result<(String, Evidence, String), (String, String)> {
        self.start_with_repeat_guarded(device, tracks, index, start_ms, resp, ctx, repeat, None)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn start_with_repeat_guarded(
        self: &Arc<Self>,
        device: String,
        tracks: Vec<Track>,
        index: usize,
        start_ms: u64,
        resp: reqwest::Response,
        ctx: &ToolCtx,
        repeat: RepeatMode,
        repeat_guard: Option<(u64, String)>,
    ) -> Result<(String, Evidence, String), (String, String)> {
        let Some(track) = tracks.get(index).cloned() else {
            return Err(("MUSIC_NO_NEXT".into(), "这一首不存在".into()));
        };
        if ctx.is_cancelled() {
            return Err(("CANCELLED".into(), "播放已撤销".into()));
        }
        // Probe the stream first: the device must be told the real rate.
        let (tx, mut rx) = tokio::sync::mpsc::channel::<PcmBlock>(64);
        let is_live = tracks.get(index).is_some_and(|t| t.source == Source::Radio);
        let live_decode_bounds =
            is_live || (track.source == Source::Dlna && resp.content_length().is_none());
        let uri_hint = (track.source == Source::Dlna).then(|| track.id.clone());
        // Diagnostic (serial 93): a repeat advance that fails at the decoder
        // must say WHAT came back, not just "unsupported format". Without the
        // status and content-type an error page and a broken MP3 look alike.
        let opened = json!({
            "device": device,
            "track": track.title,
            "source": track.source.as_str(),
            "status": resp.status().as_u16(),
            "content_type": resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or(""),
            "content_length": resp.content_length(),
            "advance": repeat_guard.is_some(),
        });
        self.note("music_stream_open", opened);
        let stream_stop = Arc::new(StreamStop::default());
        let decoder_cancel = DecoderCancel::new();
        let decoder_guard = decoder_cancel.drop_guard();
        let decoder = spawn_decoder_with_hint(
            resp,
            tx,
            live_decode_bounds,
            uri_hint,
            stream_stop.clone(),
            decoder_cancel.clone(),
        );
        let first = match tokio::time::timeout(Duration::from_secs(12), rx.recv()).await {
            Ok(Some(first)) => first,
            outcome => {
                // No audio came out. The tool error is what it always was; the
                // record additionally says WHICH failure it was, because "cannot
                // decode" and "the source never answered" look alike to the user.
                let cause = match &outcome {
                    Ok(None) => stream_stop
                        .detail()
                        .unwrap_or_else(|| "decoder_stopped".to_string()),
                    Err(_) => "no_decoded_audio_within_12s".to_string(),
                    Ok(Some(_)) => "decoder_stopped".to_string(),
                };
                self.note(
                    "music_stream_rejected",
                    json!({ "device": device, "source": track.source.as_str(),
                            "id": track.id, "title": track.title, "cause": cause }),
                );
                return Err(match outcome {
                    Ok(None) => (
                        "MUSIC_DECODE".to_string(),
                        "音频流无法解码（格式不支持）：没有播放".to_string(),
                    ),
                    Err(_) => ("MUSIC_DECODE".to_string(), "解码超时：没有播放".to_string()),
                    Ok(Some(_)) => (
                        "MUSIC_DECODE".to_string(),
                        "音频流无法解码：没有播放".to_string(),
                    ),
                });
            }
        };
        if first.pcm.is_empty() {
            return Err(("MUSIC_DECODE".into(), "音频流是空的：没有播放".into()));
        }
        let native_rate = first.sample_rate;
        let is_loopback = self.hub.device_is_loopback(&device);
        let compact_link = !is_loopback && self.hub.device_prefers_compact_media(&device);
        let (decimate_factor, rate) = select_media_decimation(native_rate, compact_link || is_live);
        // The device's `accepted` stage is an EVENT, not the terminal receipt:
        // the ticket resolves only on device_confirmed/failed/unknown, and a
        // song's device_confirmed arrives when the stream has DRAINED (minutes
        // later). Subscribe first so the stage cannot be missed.
        let mut stages = self.hub.subscribe_control();
        let lifecycle_events = stages.resubscribe();
        let (_ticket, play_id) = {
            let _controls = crate::lock_or_recover(&self.controls, "music.controls");
            let mut m = crate::lock_or_recover(&self.media, "music.media");
            if ctx.is_cancelled() {
                return Err(("CANCELLED".into(), "播放已撤销".into()));
            }
            if let Some((expected_epoch, expected_play_id)) = repeat_guard.as_ref() {
                let epoch_ok = self.media_epoch(&device) == *expected_epoch;
                let session_ok = m.get(&device).is_some_and(|s| {
                    s.state == MediaState::Playing
                        && s.play_id.as_deref() == Some(expected_play_id.as_str())
                });
                if !epoch_ok || !session_ok {
                    return Err(("CANCELLED".into(), "循环推进已被暂停或停止打断".into()));
                }
            }
            let ticket: PlayTicket = self
                .hub
                .play_begin_ref(
                    &device,
                    "media",
                    rate,
                    Some(format!("{} — {}", track.title, track.artist)),
                    Some(format!("music:{}:{}", track.source.as_str(), track.id)),
                )
                .map_err(|e| ("PLAY_FAILED".to_string(), e))?;
            let play_id = ticket.play_id.clone();
            let now = crate::id::now_ms();
            {
                m.insert(
                    device.clone(),
                    MediaSession {
                        tracks: tracks.clone(),
                        index,
                        state: MediaState::Playing,
                        position_ms: start_ms,
                        play_id: Some(play_id.clone()),
                        started_ms: now,
                        base_ms: start_ms,
                        updated_ms: now,
                        repeat,
                    },
                );
            }
            self.bump_media_epoch(&device);
            // C3: a NEW play replaces any takeover-pause marker — the marker
            // belongs to the session it paused, never to whatever plays next.
            crate::lock_or_recover(&self.takeover_pauses, "music.takeover_pauses").remove(&device);
            self.register_playback(&device, &play_id);
            (ticket, play_id)
        };
        // C3: a story's persisted position row follows every episode start, so
        // the row always names the episode actually playing.
        if track.source == Source::Story {
            self.persist_story_session(&device);
        }
        let stream_ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.supervise_playback(
            device.clone(),
            play_id.clone(),
            lifecycle_events,
            ctx.cancel_flag(),
            stream_ended.clone(),
        );
        self.note(
            "music_play_start",
            json!({ "device": device, "play_id": play_id, "source": track.source.as_str(),
                    "id": track.id, "title": track.title, "sample_rate": rate,
                    "native_sample_rate": native_rate, "compact_link": compact_link,
                    "is_live": is_live, "start_ms": start_ms, "index": index,
                    "tracks": tracks.len(), "repeat": repeat.as_str() }),
        );
        self.emit_media_state(&device, track.source, MediaStateEventKind::Started);

        // Background: feed the decoder output at a bounded lead, stop when the
        // device stopped the play (any stop) or the task is cancelled.
        {
            let rt = self.clone();
            let device = device.clone();
            let play_id = play_id.clone();
            let cancel = ctx.cancel_flag();
            tokio::spawn(async move {
                let _decoder_guard = decoder_guard;
                rt.pump(
                    device,
                    play_id,
                    rate,
                    decimate_factor,
                    is_loopback,
                    is_live,
                    start_ms,
                    first,
                    rx,
                    cancel,
                    stream_ended,
                    stream_stop,
                )
                .await;
                decoder_cancel.cancel();
                let _ = decoder.await;
            });
        }

        // Wait for the device's `streaming`/`device_confirmed` stage before
        // returning (terminal confirmation arrives only when the track drains).
        let mut accepted: Option<Option<String>> = None;
        let started = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                match stages.recv().await {
                    Ok(crate::gateway::DeviceEvent::PlayStage {
                        play_id: id,
                        stage,
                        detail,
                    }) if id == play_id => {
                        match stage.as_str() {
                            // R2-BM5/audit: `accepted` is the device's BEGIN
                            // validation, not evidence that audio reached the
                            // speaker. `streaming` = the first block was
                            // consumed; that is the first stage that may back
                            // an 「已开始播放」 fact. Keep waiting for it.
                            "streaming" | "device_confirmed" => return Ok((stage, detail)),
                            "failed" | "unknown" => return Err((stage, detail)),
                            "accepted" => {
                                accepted = Some(detail.clone());
                                continue;
                            }
                            _ => continue,
                        }
                    }
                    Ok(_) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => return Err(("closed".to_string(), None)),
                }
            }
        })
        .await;
        match started {
            Ok(Ok((stage, detail))) if stage == "device_confirmed" => Ok((
                play_id,
                Evidence::DeviceConfirmed,
                detail.unwrap_or_else(|| "device_confirmed".into()),
            )),
            Ok(Ok((_stage, detail))) => Ok((
                play_id.clone(),
                Evidence::Sent,
                format!(
                    "device streaming{}",
                    detail.map(|d| format!(": {d}")).unwrap_or_default()
                ),
            )),
            Ok(Err((stage, detail))) => Ok((
                play_id.clone(),
                Evidence::Submitted,
                format!(
                    "device reported '{stage}'{}",
                    detail.map(|d| format!(": {d}")).unwrap_or_default()
                ),
            )),
            Err(_) => match accepted {
                // The begin was validated but the device never reported the
                // first block: the stream MAY be playing. Unknown, not success.
                Some(detail) => Ok((
                    play_id,
                    Evidence::Submitted,
                    format!(
                        "device accepted the begin but reported no streaming{}",
                        detail.map(|d| format!(": {d}")).unwrap_or_default()
                    ),
                )),
                None => Ok((
                    play_id,
                    Evidence::Unknown,
                    "no confirmation within budget".into(),
                )),
            },
        }
    }

    /// Push decoded PCM to the device, no more than `PLAY_AHEAD_SECS` ahead of
    /// the speaker's own clock. Ends the stream on the last block.
    ///
    /// Every way out writes one terminal event carrying the play's
    /// playback-health record (contract v0.33), so the trace alone says whether
    /// a play ended by a decision (pause, stop, replacement), by the source
    /// (read error, idle stall), or ran to its end.
    #[allow(clippy::too_many_arguments)]
    async fn pump(
        self: Arc<Self>,
        device: String,
        play_id: String,
        rate: u32,
        decimate_factor: usize,
        is_loopback: bool,
        is_live: bool,
        start_ms: u64,
        first: PcmBlock,
        mut rx: tokio::sync::mpsc::Receiver<PcmBlock>,
        cancel: Arc<std::sync::atomic::AtomicBool>,
        stream_ended: Arc<std::sync::atomic::AtomicBool>,
        stream_stop: Arc<StreamStop>,
    ) {
        use std::sync::atomic::Ordering;
        let chunk_samples = ((rate as f64 * PUSH_CHUNK_SECS) as usize).max(320);
        let mut started = std::time::Instant::now();
        let mut last_progress = started;
        let mut health = PlayHealth::default();
        let mut gap_events = 0u32;
        let mut push_failed: Option<String> = None;
        let mut backpressure_since: Option<std::time::Instant> = None;
        let idle_timeout =
            Duration::from_millis(self.stream_idle_timeout_ms.load(Ordering::SeqCst));
        let play_ahead_budget = |elapsed_secs: f64| {
            if is_loopback {
                PLAY_AHEAD_SECS
            } else {
                remote_play_ahead_budget_secs(elapsed_secs)
            }
        };
        // M3 resume: fetch from the start and discard the first `start_ms` of
        // PCM so every source/format supports resume without server-side seek.
        let to_skip: u64 = start_ms.saturating_mul(rate as u64) / 1000;
        let mut skipped: u64 = 0;
        // Samples PUSHED by this play (lead control), and the absolute
        // position (start offset + pushed) the session reports.
        let mut pushed: u64 = 0;
        let mut seq: u64 = 0;
        let mut pending: Vec<i16> = Vec::with_capacity(chunk_samples * 2);
        let mut decimator = PcmDecimator::new(decimate_factor);
        let mut decimated: Vec<i16> = Vec::new();
        let mut first_block = Some(first);
        let mut ended = false;
        let total_ms = |pushed: u64| start_ms + pushed * 1000 / rate as u64;

        // Live radio startup jitter cushion: accumulate ~1.6 s of decoded PCM
        // (capped at 2.0 s so slow sources never stall) before releasing chunk 0
        // and starting the wall-clock play-ahead timer.
        let mut flush_prebuffered = false;
        if is_live {
            let target_samples =
                ((rate as f64 * LIVE_JITTER_PREBUFFER_SECS) as usize).max(chunk_samples);
            if let Some(PcmBlock { pcm, .. }) = first_block.take() {
                decimated.clear();
                decimator.push_into(&pcm, &mut decimated);
                if skipped < to_skip {
                    let drop = (to_skip - skipped).min(decimated.len() as u64) as usize;
                    decimated.drain(..drop);
                    skipped += drop as u64;
                }
                pending.extend_from_slice(&decimated);
            }
            let prebuf_deadline = tokio::time::Instant::now()
                + Duration::from_millis(LIVE_JITTER_PREBUFFER_MAX_WAIT_MS);
            while pending.len() < target_samples {
                if cancel.load(Ordering::SeqCst) || !self.hub.play_active(&play_id) {
                    break;
                }
                let now = tokio::time::Instant::now();
                if now >= prebuf_deadline {
                    break;
                }
                let wait = (prebuf_deadline - now).min(Duration::from_millis(50));
                tokio::select! {
                    biased;
                    b = rx.recv() => match b {
                        Some(PcmBlock { pcm, .. }) => {
                            decimated.clear();
                            decimator.push_into(&pcm, &mut decimated);
                            if skipped < to_skip {
                                let drop = (to_skip - skipped).min(decimated.len() as u64) as usize;
                                decimated.drain(..drop);
                                skipped += drop as u64;
                            }
                            pending.extend_from_slice(&decimated);
                        }
                        None => break,
                    },
                    _ = tokio::time::sleep(wait) => {}
                }
            }
            started = std::time::Instant::now();
            last_progress = started;
            flush_prebuffered = !pending.is_empty();
        }

        loop {
            let cancelled = cancel.load(Ordering::SeqCst);
            if cancelled || !self.hub.play_active(&play_id) {
                self.note_play_stopped(
                    &device,
                    &play_id,
                    total_ms(pushed),
                    cancelled,
                    &stream_stop,
                    &health,
                );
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
            // `recv() == None` is the only "decoder finished" signal (`is_closed()`
            // can be true while decoded blocks are still buffered in `rx`).
            enum Step {
                Block(PcmBlock),
                Prebuffered,
                Idle,
                Done,
            }
            let step = if flush_prebuffered {
                flush_prebuffered = false;
                Step::Prebuffered
            } else {
                match first_block.take() {
                    Some(b) => Step::Block(b),
                    None => tokio::select! {
                        biased;
                        b = rx.recv() => match b {
                            Some(b) => Step::Block(b),
                            None => Step::Done,
                        },
                        _ = tokio::time::sleep(Duration::from_millis(100)) => Step::Idle,
                    },
                }
            };
            let pcm = match step {
                Step::Prebuffered => None,
                Step::Block(PcmBlock { pcm, .. }) => {
                    // The channel was empty until now, so this is time the
                    // source/decoder delivered nothing (backpressure waits never
                    // get here: queued blocks are received without waiting).
                    let gap_ms = last_progress.elapsed().as_millis() as u64;
                    last_progress = std::time::Instant::now();
                    if health.gapped(gap_ms) {
                        // A gap only reaches the listener when the lead is thin;
                        // `min_lead_ms` on the terminal event says whether it did.
                        if gap_events < PLAYBACK_GAP_EVENTS_MAX {
                            gap_events += 1;
                            self.note(
                                "music_stream_gap",
                                json!({ "device": device, "play_id": play_id, "gap_ms": gap_ms,
                                        "sent_ms": total_ms(pushed), "source_gaps": health.source_gaps }),
                            );
                        }
                    }
                    Some(pcm)
                }
                Step::Idle => {
                    let idle_ms = last_progress.elapsed().as_millis() as u64;
                    if idle_ms >= idle_timeout.as_millis() as u64 {
                        self.fail_stream(
                            &device,
                            &play_id,
                            "music_stream_stalled",
                            json!({ "kind": "source_idle",
                                    "detail": format!("no decoded audio for {idle_ms} ms (limit {} ms)",
                                                      idle_timeout.as_millis()) }),
                            total_ms(pushed),
                            &stream_stop,
                            &health,
                        );
                        return;
                    }
                    continue;
                }
                Step::Done => {
                    if stream_stop.errored() {
                        self.fail_stream(
                            &device,
                            &play_id,
                            "music_stream_error",
                            json!({ "kind": "source_read_error",
                                    "detail": stream_stop.detail() }),
                            total_ms(pushed),
                            &stream_stop,
                            &health,
                        );
                        return;
                    }
                    if !ended {
                        decimated.clear();
                        decimator.flush_into(&mut decimated);
                        if !decimated.is_empty() {
                            if skipped < to_skip {
                                let drop = (to_skip - skipped).min(decimated.len() as u64) as usize;
                                decimated.drain(..drop);
                            }
                            pending.extend_from_slice(&decimated);
                        }
                        // Decoder finished: the remainder goes out at the same
                        // lead. Pushing it all at once fills the device buffer
                        // with minutes of audio, which makes a stop inaudible.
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
                            let ahead = pushed as f64 / rate as f64 - elapsed_secs;
                            if ahead > play_ahead_budget(elapsed_secs) {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                                continue;
                            }
                            let take = pending.len().min(chunk_samples);
                            let chunk: Vec<i16> = pending.drain(..take).collect();
                            match self.push(&play_id, &mut seq, &chunk) {
                                Ok(()) => {
                                    pushed += chunk.len() as u64;
                                    self.record_progress(&device, &play_id, total_ms(pushed));
                                    self.observe_lead(
                                        &device,
                                        &play_id,
                                        ahead,
                                        play_ahead_budget(elapsed_secs),
                                        &mut health,
                                    );
                                }
                                Err(e) => {
                                    push_failed = Some(e);
                                    break;
                                }
                            }
                        }
                        let cancelled = cancel.load(Ordering::SeqCst);
                        if cancelled || !self.hub.play_active(&play_id) {
                            self.note_play_stopped(
                                &device,
                                &play_id,
                                total_ms(pushed),
                                cancelled,
                                &stream_stop,
                                &health,
                            );
                            if cancelled && self.hub.play_accepts_output(&play_id) {
                                let _ = self.hub.stop(&play_id);
                            }
                            self.forget(&device, &play_id);
                            return;
                        }
                        // The play is still live but the device stream refused the
                        // tail. The play ends as it always did; the record says
                        // the ending was not the track running out.
                        if let Some(detail) = push_failed.as_ref() {
                            self.note(
                                "music_delivery_failed",
                                with_health(
                                    json!({ "device": device, "play_id": play_id, "sent_ms": total_ms(pushed),
                                            "cause": { "kind": "device_push_failed", "detail": detail } }),
                                    &stream_stop,
                                    &health,
                                ),
                            );
                        }
                        if self.hub.play_end(&play_id).is_ok() {
                            stream_ended.store(true, Ordering::SeqCst);
                            self.note(
                                "music_play_finished",
                                with_health(
                                    json!({ "device": device, "play_id": play_id, "sent_ms": total_ms(pushed),
                                            "delivery_failed": push_failed }),
                                    &stream_stop,
                                    &health,
                                ),
                            );
                            ended = true;
                        }
                    }
                    // `supervise_playback` is the single deterministic owner of
                    // post-stream drain, `PlayFinished` repeat advancement, and
                    // final `forget` once `play_end` has been accepted.
                    if !ended {
                        self.forget(&device, &play_id);
                    }
                    return;
                }
            };
            if let Some(pcm) = pcm {
                decimated.clear();
                decimator.push_into(&pcm, &mut decimated);
                if decimated.is_empty() {
                    continue;
                }
                if skipped < to_skip {
                    let drop = (to_skip - skipped).min(decimated.len() as u64) as usize;
                    decimated.drain(..drop);
                    skipped += drop as u64;
                    if decimated.is_empty() {
                        continue;
                    }
                }
                pending.extend_from_slice(&decimated);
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
                // Lead control: wall clock since start is the speaker's
                // position (the device answers stops in ~40 ms; nothing else
                // reports playhead). Only what THIS play pushed counts — the
                // resume offset is already behind us.
                let elapsed_secs = started.elapsed().as_secs_f64();
                let ahead = pushed as f64 / rate as f64 - elapsed_secs;
                if ahead > play_ahead_budget(elapsed_secs) {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
                let chunk: Vec<i16> = pending.drain(..chunk_samples).collect();
                match self.push(&play_id, &mut seq, &chunk) {
                    Ok(()) => {
                        pushed += chunk_samples as u64;
                        self.record_progress(&device, &play_id, total_ms(pushed));
                        self.observe_lead(
                            &device,
                            &play_id,
                            ahead,
                            play_ahead_budget(elapsed_secs),
                            &mut health,
                        );
                    }
                    Err(detail) => {
                        // This used to drop the session without a word, so a
                        // play that ended here left no trace of why.
                        let cancelled = cancel.load(Ordering::SeqCst);
                        if cancelled || !self.hub.play_active(&play_id) {
                            self.note_play_stopped(
                                &device,
                                &play_id,
                                total_ms(pushed),
                                cancelled,
                                &stream_stop,
                                &health,
                            );
                        } else {
                            self.note(
                                "music_delivery_failed",
                                with_health(
                                    json!({ "device": device, "play_id": play_id, "sent_ms": total_ms(pushed),
                                            "cause": { "kind": "device_push_failed", "detail": detail } }),
                                    &stream_stop,
                                    &health,
                                ),
                            );
                        }
                        self.forget(&device, &play_id);
                        return;
                    }
                }
            }
        }
    }

    pub(super) fn push(&self, play_id: &str, seq: &mut u64, chunk: &[i16]) -> Result<(), String> {
        let bytes: Vec<u8> = chunk.iter().flat_map(|&s| s.to_le_bytes()).collect();
        let r = self.hub.play_chunk(play_id, *seq, &bytes);
        *seq += 1;
        r
    }

    /// Contract v0.33: note when a play that had a healthy push lead loses it.
    /// The lead is audio sent minus wall clock; under a quarter of the budget
    /// this core is no longer staying ahead of the speaker, so a rebuffer on the
    /// device follows unless the source recovers.
    fn observe_lead(
        &self,
        device: &str,
        play_id: &str,
        ahead_secs: f64,
        budget_secs: f64,
        health: &mut PlayHealth,
    ) {
        if health.pushed(ahead_secs, budget_secs) {
            self.note(
                "music_playback_lead_low",
                json!({ "device": device, "play_id": play_id,
                                "lead_ms": (ahead_secs * 1000.0).round() as u64,
                                "budget_ms": (budget_secs * 1000.0).round() as u64,
                                "episode": health.lead_low_episodes }),
            );
        }
    }

    /// Who ended a play, read from the session the play belongs to. The cancel
    /// flag carries no reason, so the session is the fact: a pause keeps the
    /// session without a play id, a stop removes it, a replacement keeps a
    /// `Playing` session under a newer play id, and a cancelled turn leaves
    /// everything in place. Anything else ended on the device or its link.
    fn play_end_actor(&self, device: &str, play_id: &str, cancelled: bool) -> &'static str {
        let media = crate::lock_or_recover(&self.media, "music.media");
        match media.get(device) {
            None => "stop",
            Some(s) if s.state == MediaState::Paused => "pause",
            Some(s) if s.play_id.as_deref() != Some(play_id) => "replaced",
            Some(_) if cancelled => "turn_cancelled",
            Some(_) => "device_or_link",
        }
    }

    /// `music_play_stopped`: someone ended the play before its stream ran out.
    fn note_play_stopped(
        &self,
        device: &str,
        play_id: &str,
        sent_ms: u64,
        cancelled: bool,
        stream_stop: &StreamStop,
        health: &PlayHealth,
    ) {
        self.note(
            "music_play_stopped",
            with_health(
                json!({ "device": device, "play_id": play_id, "sent_ms": sent_ms, "cancelled": cancelled,
                        "cause": { "kind": "ended_by", "detail": self.play_end_actor(device, play_id, cancelled) } }),
                stream_stop,
                health,
            ),
        );
    }

    /// The stream failed under a live play: record the cause together with the
    /// session's health, stop the device, and drop the session.
    fn fail_stream(
        &self,
        device: &str,
        play_id: &str,
        kind: &str,
        cause: Value,
        sent_ms: u64,
        stream_stop: &StreamStop,
        health: &PlayHealth,
    ) {
        self.note(
            kind,
            with_health(
                json!({ "device": device, "play_id": play_id, "sent_ms": sent_ms, "cause": cause }),
                stream_stop,
                health,
            ),
        );
        if self.hub.play_accepts_output(play_id) {
            let _ = self.hub.stop(play_id);
        }
        self.forget(device, play_id);
    }

    /// Natural playback end hook (never called on user stop/cancel/pause):
    /// if `repeat` is `One` or `All` for a still-playing music session whose
    /// `play_id` matches, start the next track from `start_ms = 0`; otherwise
    /// retire the session via `forget`.
    /// Boxed to break the async opaque-type cycle (`start_with_repeat_guarded -> supervise_playback -> on_natural_play_end -> start_with_repeat_guarded`).
    pub(crate) fn on_natural_play_end(
        self: &Arc<Self>,
        device: &str,
        play_id: &str,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let this = self.clone();
        let device = device.to_string();
        let play_id = play_id.to_string();
        let cancelled = cancel.load(std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            if cancelled {
                this.forget(&device, &play_id);
                return;
            }
            // Register the advance cancel token and snapshot the session epoch
            // inside one `controls -> media` critical section so a concurrent
            // `begin_pause` or `discard_media` cannot miss the token or be
            // overwritten later.
            let next_job = {
                let mut controls = crate::lock_or_recover(&this.controls, "music.controls");
                let m = crate::lock_or_recover(&this.media, "music.media");
                match m.get(&device) {
                    Some(s)
                        if s.state == MediaState::Playing
                            && s.play_id.as_deref() == Some(play_id.as_str()) =>
                    {
                        next_repeat_index(s).map(|next_idx| {
                            let expected_epoch = this.media_epoch(&device);
                            let next_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
                            let tokens = controls.entry(device.clone()).or_default();
                            tokens.retain(|t| t.strong_count() != 0);
                            tokens.push(Arc::downgrade(&next_cancel));
                            (
                                s.tracks.clone(),
                                next_idx,
                                s.repeat,
                                expected_epoch,
                                next_cancel,
                            )
                        })
                    }
                    _ => return,
                }
            };
            let Some((tracks, next_idx, repeat, expected_epoch, next_cancel)) = next_job else {
                // C3 (M-5, 2026-12): a story album ALWAYS advances while a next
                // episode exists — after a bounded lead-in, with no gap-filling
                // silence ever pushed. The same epoch guard as the repeat path
                // refuses the start when a pause/stop/new play happened during
                // the gap.
                let story_job = {
                    let mut controls = crate::lock_or_recover(&this.controls, "music.controls");
                    let m = crate::lock_or_recover(&this.media, "music.media");
                    match m.get(&device) {
                        Some(s)
                            if s.state == MediaState::Playing
                                && s.play_id.as_deref() == Some(play_id.as_str()) =>
                        {
                            next_story_index(s).map(|next_idx| {
                                let expected_epoch = this.media_epoch(&device);
                                let next_cancel =
                                    Arc::new(std::sync::atomic::AtomicBool::new(false));
                                let tokens = controls.entry(device.clone()).or_default();
                                tokens.retain(|t| t.strong_count() != 0);
                                tokens.push(Arc::downgrade(&next_cancel));
                                (s.tracks.clone(), next_idx, expected_epoch, next_cancel)
                            })
                        }
                        _ => None,
                    }
                };
                let Some((story_tracks, story_next, story_epoch, story_cancel)) = story_job else {
                    this.forget_with_kind(&device, &play_id, MediaStateEventKind::NaturalEnd);
                    return;
                };
                this.retire_playback(&device, &play_id);
                let story_next_title = story_tracks
                    .get(story_next)
                    .map(|t| t.title.clone())
                    .unwrap_or_default();
                let story_count = story_tracks.len();
                let advance_device = device.clone();
                let advance_prev = play_id.clone();
                let this = this.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(STORY_ADVANCE_GAP_MS)).await;
                    if story_cancel.load(std::sync::atomic::Ordering::SeqCst) {
                        return;
                    }
                    match this
                        .play_index_with_repeat_guarded(
                            advance_device.clone(),
                            story_tracks,
                            story_next,
                            0,
                            story_cancel,
                            RepeatMode::Off,
                            Some((story_epoch, advance_prev.clone())),
                        )
                        .await
                    {
                        Ok((new_play_id, _, _)) => {
                            this.note(
                                "media_story_advance",
                                json!({
                                    "device": advance_device,
                                    "prev_play_id": advance_prev,
                                    "play_id": new_play_id,
                                    "index": story_next,
                                    "tracks": story_count,
                                    "title": story_next_title,
                                    "gap_ms": STORY_ADVANCE_GAP_MS,
                                }),
                            );
                        }
                        Err((code, _)) if code == "CANCELLED" => {
                            // Interrupted by a concurrent pause/stop/new play
                            // during the gap: the guarded start refused, so the
                            // newer session state stands and the record stays
                            // quiet (the pause/stop wrote its own fact).
                        }
                        Err((code, detail)) => {
                            this.note(
                                "media_story_advance_failed",
                                json!({
                                    "device": advance_device,
                                    "play_id": advance_prev,
                                    "index": story_next,
                                    "code": code,
                                    "detail": detail,
                                }),
                            );
                            this.forget(&advance_device, &advance_prev);
                        }
                    }
                });
                return;
            };
            this.retire_playback(&device, &play_id);
            let next_title = tracks
                .get(next_idx)
                .map(|t| t.title.clone())
                .unwrap_or_default();
            let track_count = tracks.len();
            match this
                .play_index_with_repeat_guarded(
                    device.clone(),
                    tracks,
                    next_idx,
                    0,
                    next_cancel,
                    repeat,
                    Some((expected_epoch, play_id.clone())),
                )
                .await
            {
                Ok((new_play_id, _, _)) => {
                    this.note(
                        "media_repeat_advance",
                        json!({
                            "device": device,
                            "prev_play_id": play_id,
                            "play_id": new_play_id,
                            "repeat": repeat.as_str(),
                            "index": next_idx,
                            "tracks": track_count,
                            "title": next_title,
                        }),
                    );
                }
                Err((code, _)) if code == "CANCELLED" => {
                    // Interrupted by a concurrent pause/stop/new play: do not
                    // emit failure or overwrite the newer session state.
                }
                Err((code, detail)) => {
                    this.note(
                        "media_repeat_failed",
                        json!({
                            "device": device,
                            "play_id": play_id,
                            "repeat": repeat.as_str(),
                            "code": code,
                            "detail": detail,
                        }),
                    );
                    this.forget(&device, &play_id);
                }
            }
        })
    }

    /// The pump is done with this play. A session that still points at it is
    /// over (the song finished, or someone stopped it without asking us to
    /// keep it) — remove it. A session that was PAUSED first already cleared
    /// `play_id`, so a pause survives the pump exiting.
    pub(crate) fn forget(&self, device: &str, play_id: &str) {
        self.forget_with_kind(device, play_id, MediaStateEventKind::Stopped);
    }

    fn forget_with_kind(&self, device: &str, play_id: &str, kind: MediaStateEventKind) {
        self.forget_with_kind_and_reason(device, play_id, kind, None);
    }

    pub(super) fn forget_with_kind_and_reason(
        &self,
        device: &str,
        play_id: &str,
        kind: MediaStateEventKind,
        reason: Option<&str>,
    ) {
        let mut m = crate::lock_or_recover(&self.media, "music.media");
        if m.get(device)
            .map(|s| s.state == MediaState::Playing && s.play_id.as_deref() == Some(play_id))
            .unwrap_or(false)
        {
            let removed = m.remove(device);
            self.retire_playback(device, play_id);
            drop(m);
            let mut source_for_event = None;
            // C3: an album that ran to its natural end has nothing left to
            // resume — the persisted row goes with it. A mid-album exit keeps
            // the row (the advance task, if it ran, already wrote the next
            // episode; a failed advance leaves the finished episode, so
            // 「继续播放」 after a restart replays it from its start instead of
            // silently dropping the album).
            if let Some(s) = removed {
                source_for_event = s.current().map(|t| t.source);
                if s.current().is_some_and(|t| t.source == Source::Story)
                    && next_story_index(&s).is_none()
                {
                    self.story_progress_remove(device);
                }
            }
            if let Some(src) = source_for_event {
                self.emit_media_state_with_reason(device, src, kind, reason);
            }
            self.note(
                "media_session_ended",
                json!({ "device": device, "play_id": play_id }),
            );
        }
    }

    // --- C3: persisted story position (restarts / reconnects) -----------------

    /// The whole persisted map, parsed leniently: a corrupt or foreign row is
    /// an empty map, never an error the resume path must handle.
    fn story_progress_all(&self) -> serde_json::Map<String, Value> {
        self.store
            .config_get(STORY_PROGRESS_KEY)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    }

    fn story_progress_remove(&self, device: &str) {
        // P2-1: the row is one map for all devices — serialize the
        // read-modify-write so a concurrent `persist_story_session` for a
        // sibling device cannot clobber this removal (or vice versa).
        let _guard = crate::lock_or_recover(&self.story_progress_lock, "music.story_progress");
        let mut map = self.story_progress_all();
        if map.remove(device).is_some() {
            let raw = serde_json::to_string(&Value::Object(map)).unwrap_or_default();
            let _ = self.store.config_set(STORY_PROGRESS_KEY, &raw);
        }
    }

    /// Snapshot the CURRENT story session (tracks + episode index + heard
    /// position) into the store. The tracks carry the album queue, so a resume
    /// after a restart never re-searches — same rule as an in-memory 「继续」.
    pub(crate) fn persist_story_session(&self, device: &str) {
        let entry = {
            let m = crate::lock_or_recover(&self.media, "music.media");
            let Some(s) = m.get(device) else {
                return;
            };
            if !s.current().is_some_and(|t| t.source == Source::Story) {
                return;
            }
            json!({
                "tracks": s.tracks,
                "index": s.index,
                "position_ms": s.position_ms,
                "updated_ms": crate::id::now_ms(),
            })
        };
        // P2-1: the `media` snapshot above is released; serialize the full KV
        // read-modify-write (`config_get` -> modify -> `config_set`) so a
        // concurrent remove/persist for another device cannot lose this write
        // (or be lost by it).
        let _guard = crate::lock_or_recover(&self.story_progress_lock, "music.story_progress");
        let mut map = self.story_progress_all();
        map.insert(device.to_string(), entry);
        if let Ok(raw) = serde_json::to_string(&Value::Object(map)) {
            let _ = self.store.config_set(STORY_PROGRESS_KEY, &raw);
        }
    }

    /// C3: is there a FRESH persisted story row for `device`? Synchronous and
    /// cheap (one KV read) so 「继续」 only claims a resume when the row
    /// actually exists — no bookmark and no row is an honest "nothing to
    /// resume", never a speculative play that immediately refuses.
    pub fn story_resume_candidate(&self, device: &str) -> bool {
        let map = self.story_progress_all();
        let Some(entry) = map.get(device) else {
            return false;
        };
        let persisted_ms = entry["updated_ms"].as_u64().unwrap_or(0);
        persisted_ms != 0
            && crate::id::now_ms().saturating_sub(persisted_ms) <= STORY_PERSIST_TTL_MS
            && entry["tracks"].as_array().is_some_and(|t| !t.is_empty())
    }

    /// 「继续播放」 with no live session: resume the persisted story position.
    /// Bounded by `STORY_PERSIST_TTL_MS` (24 h) and by the binding check the
    /// stream open already does, so a stale row after a story-svc move fails
    /// named instead of playing something else. The resume reads from the
    /// LISTENED position (the row holds the paused heard position, and an
    /// episode-start row holds 0).
    pub async fn resume_story_persisted(
        self: &Arc<Self>,
        device: &str,
        cancel: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<(String, String, String), (String, String)> {
        let (tracks, index, position_ms, persisted_ms) = {
            let map = self.story_progress_all();
            let Some(entry) = map.get(device) else {
                return Err(("STORY_NO_PERSISTED".into(), "没有还在续播范围的故事".into()));
            };
            let tracks: Vec<Track> =
                match serde_json::from_value::<Vec<Track>>(entry["tracks"].clone()) {
                    Ok(t) if !t.is_empty() => t,
                    _ => {
                        return Err((
                            "STORY_PERSISTED_CORRUPT".into(),
                            "故事断点已失效，请重新点播".into(),
                        ))
                    }
                };
            let index = entry["index"].as_u64().unwrap_or(0) as usize;
            if index >= tracks.len() {
                return Err((
                    "STORY_PERSISTED_CORRUPT".into(),
                    "故事断点已失效，请重新点播".into(),
                ));
            }
            (
                tracks,
                index,
                entry["position_ms"].as_u64().unwrap_or(0),
                entry["updated_ms"].as_u64().unwrap_or(0),
            )
        };
        if persisted_ms == 0
            || crate::id::now_ms().saturating_sub(persisted_ms) > STORY_PERSIST_TTL_MS
        {
            return Err(("STORY_PERSISTED_EXPIRED".into(), "故事断点已过期".into()));
        }
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(("CANCELLED".into(), "播放已撤销".into()));
        }
        self.register_control(device, cancel.clone());
        let track = tracks.get(index).cloned().ok_or((
            "STORY_PERSISTED_CORRUPT".into(),
            "故事断点已失效".to_string(),
        ))?;
        let title = track.title.clone();
        self.note(
            "media_story_resume_persisted_start",
            json!({ "device": device, "index": index, "position_ms": position_ms,
                    "title": title, "persisted_age_ms": crate::id::now_ms().saturating_sub(persisted_ms) }),
        );
        let (play_id, _evidence, detail) = self
            .play_index_with_repeat(
                device.to_string(),
                tracks,
                index,
                position_ms,
                cancel,
                RepeatMode::Off,
            )
            .await?;
        Ok((play_id, title, detail))
    }

    /// C3: auto-resume the media a WAKE paused once the interaction session
    /// has ended cleanly. One-shot: the takeover marker is consumed under the
    /// media lock, so a raced second call is a named no-op. An explicit
    /// 暂停播放 session, a stopped session, and a device that started playing
    /// again all decline here — the owner rule (explicit stop and retreat
    /// NEVER resume) is structural: those paths discard the session whole.
    pub async fn auto_resume_takeover_paused(self: &Arc<Self>, device: &str, why: &str) {
        // One-shot: the takeover marker is consumed first, so a raced second
        // call is a named no-op. The session must still be PAUSED — a new play
        // or a stop already answered for it.
        let marker =
            crate::lock_or_recover(&self.takeover_pauses, "music.takeover_pauses").remove(device);
        let Some(pause_ms) = marker else {
            return;
        };
        let session = {
            let m = crate::lock_or_recover(&self.media, "music.media");
            let Some(s) = m.get(device).filter(|s| s.state == MediaState::Paused) else {
                return;
            };
            s.clone()
        };
        let title = session
            .current()
            .map(|t| t.title.clone())
            .unwrap_or_default();
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        match self
            .control_with_cancel(device, "resume", None, cancel, None)
            .await
        {
            Ok(out) => {
                self.note(
                    "media_takeover_auto_resumed",
                    json!({ "device": device, "why": why, "title": title,
                            "position_ms": session.position_ms,
                            "paused_ms": crate::id::now_ms().saturating_sub(pause_ms),
                            "detail": out.detail }),
                );
            }
            Err(e) => {
                self.note(
                    "media_takeover_auto_resume_failed",
                    json!({ "device": device, "why": why, "title": title,
                            "error": e.to_string() }),
                );
            }
        }
    }

    /// The pump reports how much it has pushed; the session keeps it so a
    /// pause can say how far the song got.
    pub(super) fn record_progress(&self, device: &str, play_id: &str, position_ms: u64) {
        let mut m = crate::lock_or_recover(&self.media, "music.media");
        if let Some(s) = m.get_mut(device) {
            if s.play_id.as_deref() == Some(play_id) && s.state == MediaState::Playing {
                s.position_ms = position_ms;
            }
        }
    }

    pub(super) fn note(&self, kind: &str, payload: Value) {
        // Media events go to the trace ring the console reads, through the
        // same recorder the voice pipeline uses.
        tracing::info!(kind, %payload, "music");
        if let Some(sink) = crate::lock_or_recover(&self.event_sink, "music.event_sink").as_ref() {
            sink(kind, payload);
        }
    }

    /// Wired by the API/voice layer so music events show up in the same event
    /// ring as every other device fact.
    pub fn set_event_sink(&self, sink: Arc<dyn Fn(&str, Value) + Send + Sync>) {
        *crate::lock_or_recover(&self.event_sink, "music.event_sink") = Some(sink);
    }

    // --- M3: media control -------------------------------------------------

    /// The voice pipeline owns program bookmarks; the resolver asks it.
    pub fn attach_voice(&self, voice: &Arc<crate::voice::VoicePipeline>) {
        *crate::lock_or_recover(&self.voice, "music.voice") = Some(Arc::downgrade(voice));
    }

    pub(super) fn voice(&self) -> Option<Arc<crate::voice::VoicePipeline>> {
        crate::lock_or_recover(&self.voice, "music.voice")
            .as_ref()
            .and_then(|w| w.upgrade())
    }

    /// The session for this device, dropping an expired PAUSED one. A paused
    /// session is resumable for `MEDIA_SESSION_TTL_MS` (10 min, user decision
    /// 2026-11-13); after that it is gone and 「继续」 says there is nothing.
    fn live_session(&self, device: &str) -> Option<MediaSession> {
        let now = crate::id::now_ms();
        let mut m = crate::lock_or_recover(&self.media, "music.media");
        let expired = match m.get(device) {
            Some(s) => {
                s.state == MediaState::Paused
                    && now.saturating_sub(s.updated_ms) > MEDIA_SESSION_TTL_MS
            }
            None => return None,
        };
        if expired {
            m.remove(device);
            drop(m);
            self.note(
                "media_session_expired",
                json!({ "device": device, "ttl_ms": MEDIA_SESSION_TTL_MS }),
            );
            return None;
        }
        m.get(device).cloned()
    }

    /// Every live session, keyed by device (`/mode` and the console read this).
    pub fn sessions_json(&self) -> Value {
        let devices: Vec<String> = {
            let m = crate::lock_or_recover(&self.media, "music.media");
            m.keys().cloned().collect()
        };
        let mut out = serde_json::Map::new();
        for d in devices {
            if let Some(s) = self.live_session(&d) {
                out.insert(d, s.to_json());
            }
        }
        Value::Object(out)
    }

    pub fn media_present(&self, device: &str) -> bool {
        self.live_session(device).is_some()
    }

    /// Playing / paused / nothing — the precedence rule needs the difference
    /// (foreground media outranks a program bookmark; two PAUSED things ask).
    pub fn media_state(&self, device: &str) -> Option<MediaState> {
        self.live_session(device).map(|s| s.state)
    }

    /// Side-effect-free check for hot voice paths: true only when `device`
    /// transitioned to `MediaState::Paused` within `MEDIA_PAUSE_FLUSH_WINDOW_MS`
    /// (while its `StopReceipt` may still be in flight), without cloning
    /// `MediaSession`, mutating session entries, or emitting notes.
    pub fn media_pause_in_flight(&self, device: &str, now_ms: u64) -> bool {
        let m = crate::lock_or_recover(&self.media, "music.media");
        m.get(device).is_some_and(|s| {
            s.state == MediaState::Paused
                && now_ms.saturating_sub(s.updated_ms) <= Self::MEDIA_PAUSE_FLUSH_WINDOW_MS
        })
    }

    pub fn media_session(&self, device: &str) -> Option<MediaSession> {
        self.peek_live_session(device)
    }

    /// Read-only view of the session: an expired PAUSED one reads as `None`
    /// but stays in the map (no `media_session_expired` note, no removal).
    /// Callers that only want to answer "is there anything to resume?" must not
    /// mutate session state or emit an event. Eviction is not this function's
    /// job — there is no sweep in `music`; the TTL is enforced (and the stale
    /// entry dropped) by `live_session`, which is also where a caller gets the
    /// `media_session_expired` note.
    pub fn peek_live_session(&self, device: &str) -> Option<MediaSession> {
        let now = crate::id::now_ms();
        let m = crate::lock_or_recover(&self.media, "music.media");
        let session = m.get(device)?;
        let expired = session.state == MediaState::Paused
            && now.saturating_sub(session.updated_ms) > MEDIA_SESSION_TTL_MS;
        if expired {
            None
        } else {
            Some(session.clone())
        }
    }

    #[cfg(test)]
    pub(crate) fn seed_media_session_for_test(&self, device: &str, session: MediaSession) {
        crate::lock_or_recover(&self.media, "music.media").insert(device.to_string(), session);
    }

    /// Mark the session paused and ask the device to flush. Synchronous on
    /// purpose: the WAKE path needs the position captured before anything
    /// else stops the play. The receipt (if any) is awaited by the caller.
    fn begin_pause(
        this: &Arc<Self>,
        device: &str,
        why: &str,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Option<(String, u64, StopSubmission, bool)> {
        let now = crate::id::now_ms();
        let (title, position, play_id, source) = {
            let controls = crate::lock_or_recover(&this.controls, "music.controls");
            let mut m = crate::lock_or_recover(&this.media, "music.media");
            if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst)) {
                return None;
            }
            let s = m.get_mut(device)?;
            if s.state != MediaState::Playing {
                return None;
            }
            // Sweep any in-flight play/repeat-advance tokens so an opening
            // next-track stream cannot overwrite this Paused state.
            if let Some(tokens) = controls.get(device) {
                for token in tokens.iter().filter_map(Weak::upgrade) {
                    if cancel.is_some_and(|caller| std::ptr::eq(caller, token.as_ref())) {
                        continue;
                    }
                    token.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
            let title = s.current().map(|t| t.title.clone()).unwrap_or_default();
            let source = s.current().map(|t| t.source);
            let heard = s.heard_ms(now);
            let play_id = s.play_id.take();
            if let Some(id) = play_id.as_deref() {
                this.retire_playback(device, id);
            }
            s.state = MediaState::Paused;
            s.position_ms = heard;
            s.updated_ms = now;
            this.bump_media_epoch(device);
            (title, heard, play_id, source)
        };
        if let Some(src) = source {
            this.emit_media_state_with_reason(device, src, MediaStateEventKind::Paused, Some(why));
        }
        // C3: only a WAKE takeover pause may auto-resume when the interaction
        // session later ends cleanly. An explicit 暂停播放 (why = the person's
        // word or the tool) clears the marker — the person's hold is never
        // resumed on its own.
        let takeover = why == "wake_takeover" || why == "wake_takeover_retry";
        if takeover {
            crate::lock_or_recover(&this.takeover_pauses, "music.takeover_pauses")
                .insert(device.to_string(), crate::id::now_ms());
        } else {
            crate::lock_or_recover(&this.takeover_pauses, "music.takeover_pauses").remove(device);
        }
        // C3: the pause is the moment the listened position is stable — the
        // story position row updates here, so a restart resumes from what was
        // actually heard, not from the buffered-ahead position.
        this.persist_story_session(device);
        let rx = play_id
            .as_deref()
            .map(|p| this.hub.stop_and_wait(p))
            .unwrap_or(StopSubmission::NoActivePlay);
        this.note(
            "media_paused",
            json!({ "device": device, "why": why, "title": title,
                    "position_ms": position, "play_id": play_id }),
        );
        let had_play = play_id.is_some();
        Some((title, position, rx, had_play))
    }

    /// Voice/takeover path: record the pause now, watch the flush later.
    pub fn pause_now(self: &Arc<Self>, device: &str, why: &str) -> Option<(String, u64)> {
        let (title, position, rx, had_play) = Self::begin_pause(self, device, why, None)?;
        let this = self.clone();
        let device = device.to_string();
        tokio::spawn(async move {
            let outcome = rx.settle(Duration::from_secs(2), None).await;
            this.note("media_pause_receipt", json!({ "device": device, "flushed": outcome.confirmed(), "stop_outcome":outcome, "no_live_play":!had_play }));
        });
        Some((title, position))
    }

    /// Tool path: the person is waiting for the sentence, so the flush is
    /// awaited (bounded). Hardware evidence remains typed through the caller.
    async fn pause_and_wait(
        this: &Arc<Self>,
        device: &str,
        why: &str,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<(String, u64, StopOutcome, bool), MusicError> {
        let Some((title, position, rx, had_play)) =
            Self::begin_pause(this, device, why, Some(cancel))
        else {
            // Already paused (handled by the caller as a no-op) or the
            // session vanished between the read and the pause: nothing was
            // paused, so do not hand back a success.
            return Err(MusicError::NoMedia);
        };
        let outcome = rx.settle(Duration::from_millis(1500), Some(cancel)).await;
        Ok((title, position, outcome, had_play))
    }

    /// Tool path for stop: DISCARD the session now, then wait (bounded) for
    /// the device's flush receipt — the fact may only say 「已停止」 when the
    /// device answered.
    async fn stop_and_wait(
        self: &Arc<Self>,
        device: &str,
        why: &str,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Option<(String, StopOutcome, bool)> {
        let (title, play_id) = self.discard_media_with_reason(device, Some(cancel), Some(why))?;
        let submission = play_id
            .as_deref()
            .map(|p| self.hub.stop_and_wait(p))
            .unwrap_or(StopSubmission::NoActivePlay);
        let outcome = submission
            .settle(Duration::from_millis(1500), Some(cancel))
            .await;
        self.note("media_stopped", json!({ "device": device, "why": why, "title": title, "confirmed": outcome.confirmed(), "stop_outcome":outcome, "no_live_play":play_id.is_none() }));
        Some((title, outcome, play_id.is_some()))
    }

    #[cfg(test)]
    pub(super) fn discard_media(
        &self,
        device: &str,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Option<(String, Option<String>)> {
        self.discard_media_with_reason(device, cancel, None)
    }

    fn discard_media_with_reason(
        &self,
        device: &str,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        reason: Option<&str>,
    ) -> Option<(String, Option<String>)> {
        let controls = crate::lock_or_recover(&self.controls, "music.controls");
        let mut media = crate::lock_or_recover(&self.media, "music.media");
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst)) {
            return None;
        }
        if let Some(tokens) = controls.get(device) {
            for token in tokens.iter().filter_map(Weak::upgrade) {
                if cancel.is_some_and(|caller| std::ptr::eq(caller, token.as_ref())) {
                    continue;
                }
                token.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        self.bump_media_epoch(device);
        let session = media.remove(device)?;
        if let Some(id) = session.play_id.as_deref() {
            self.retire_playback(device, id);
        }
        // C3: a DISCARD is terminal (停止播放 / 退下) — the persisted story
        // row and the takeover marker go with the session, so a later 「继续」
        // starts fresh instead of un-stopping what the person ended (owner
        // rule 2026-12).
        crate::lock_or_recover(&self.takeover_pauses, "music.takeover_pauses").remove(device);
        let story_source = session.current().is_some_and(|t| t.source == Source::Story);
        let source = session.current().map(|t| t.source);
        // P2-1: release the `media` lock BEFORE the story-progress KV write —
        // the store critical section never runs under the session map lock.
        drop(media);
        if let Some(src) = source {
            self.emit_media_state_with_reason(device, src, MediaStateEventKind::Stopped, reason);
        }
        if story_source {
            self.story_progress_remove(device);
        }
        Some((
            session
                .current()
                .map(|t| t.title.clone())
                .unwrap_or_default(),
            session.play_id,
        ))
    }

    /// Stop means DISCARD (the session is gone). Pause keeps it.
    pub fn stop_now(self: &Arc<Self>, device: &str, why: &str) -> Option<String> {
        let (title, play_id) = self.discard_media_with_reason(device, None, Some(why))?;
        if let Some(play_id) = play_id {
            let _ = self.hub.stop(&play_id);
        }
        self.note(
            "media_stopped",
            json!({ "device": device, "why": why, "title": title }),
        );
        Some(title)
    }

    /// Start a `story.play` stream or multi-episode album queue as a first-class
    /// resumable `MediaSession` (`Source::Story`, `#118` / `#252`) so pause,
    /// wake-interrupt, `"继续播放"` bookmark resume, and `"下一首"` episode
    /// switching work identically to music tracks.
    pub(crate) async fn start_story_queue(
        self: &Arc<Self>,
        device: String,
        tracks: Vec<Track>,
        index: usize,
        ctx: &ToolCtx,
    ) -> Result<(String, Evidence, String), (String, String)> {
        let Some(track) = tracks.get(index) else {
            return Err(("STORY_NOT_FOUND".into(), "无效的故事分集索引".into()));
        };
        self.register_control(&device, ctx.cancel_flag());
        let resp = self.open_story_stream(track).await?;
        self.start(device, tracks, index, 0, resp, ctx).await
    }

    async fn open_story_stream(
        &self,
        track: &Track,
    ) -> Result<reqwest::Response, (String, String)> {
        let svc = crate::config::ConfigService::new(self.store.clone());
        let cfg = svc
            .personal_endpoint(crate::config::STORY_KEY)
            .unwrap_or_default();
        if !cfg.is_ready() {
            return Err(("STORY_UNCONFIGURED".into(), "故事服务未配置".into()));
        }
        let expected_binding = format!("story|{}", cfg.url.trim_end_matches('/'));
        if track.binding != expected_binding {
            return Err((
                "STORY_BINDING_MISMATCH".into(),
                "故事服务配置已变更，请重新点播".into(),
            ));
        }
        if track.id.is_empty()
            || track.id.contains("..")
            || track
                .id
                .chars()
                .any(|c| matches!(c, '/' | '\\' | '?' | '#') || c.is_whitespace() || c.is_control())
        {
            return Err(("STORY_INVALID_ID".into(), "无效的故事曲目 ID".into()));
        }
        let url = format!("{}/v1/stream/{}", cfg.url.trim_end_matches('/'), track.id);
        if let Err(e) =
            crate::tool::http::validate_news_url(&url, self.store.allows_loopback_public())
        {
            return Err(("INVALID_URL".into(), e.to_string()));
        }
        let mut req = self.story_stream_client.get(&url);
        if let Ok(Some(tok)) = svc.personal_token(crate::config::STORY_TOKEN_SECRET) {
            if !tok.trim().is_empty() {
                req = req.bearer_auth(tok.trim());
            }
        }
        let resp = req.send().await.map_err(|e| {
            (
                "STORY_STREAM_ERROR".into(),
                format!("故事续播取流失败：{e}"),
            )
        })?;
        if !resp.status().is_success() {
            return Err((
                "STORY_STREAM_ERROR".into(),
                format!("故事续播 HTTP 错误：{}", resp.status().as_u16()),
            ));
        }
        Ok(resp)
    }

    /// Start a `radio.play` live stream as a first-class `MediaSession`
    /// (`Source::Radio`, C-003) so pause/resume (always re-opening the live
    /// stream from `start_ms = 0`) and `"下一首"` / `"换个台"` across candidate
    /// stations work seamlessly.
    /// Best-effort append of additional tracks (e.g. background `/v1/stations`
    /// warm-up after a cold `radio.play`) behind the currently playing session
    /// identified by `(device, play_id)`.
    pub(crate) fn append_queue_tracks(&self, device: &str, play_id: &str, extra: Vec<Track>) {
        if extra.is_empty() {
            return;
        }
        let mut m = crate::lock_or_recover(&self.media, "music.media");
        let Some(session) = m.get_mut(device) else {
            return;
        };
        if session.play_id.as_deref() != Some(play_id) {
            return;
        }
        for track in extra {
            if !session.tracks.iter().any(|t| t.id == track.id) {
                session.tracks.push(track);
            }
        }
    }

    /// Live media progress snapshot for external renderers (DLNA GetPositionInfo):
    /// returns `(state, heard_ms, current_track)` for the active session on `device`.
    pub fn media_progress(&self, device: &str) -> Option<(MediaState, u64, Track)> {
        let now = crate::id::now_ms();
        let s = self.live_session(device)?;
        let track = s.current()?.clone();
        let pos = match s.state {
            MediaState::Playing => s.heard_ms(now),
            MediaState::Paused => s.position_ms,
        };
        Some((s.state, pos, track))
    }

    /// Start playing a UPnP / DLNA audio URI on `device` through the shared
    /// `media` channel (same decoder, ducking, and barge-in semantics as music).
    pub async fn start_dlna(
        self: &Arc<Self>,
        device: String,
        uri: String,
        title: String,
        artist: String,
        start_ms: u64,
        core_http_port: u16,
    ) -> Result<(String, Evidence, String), (String, String)> {
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ctx = ToolCtx::new(format!("dlna:{device}"), crate::id::next("D"), cancel);
        self.register_control(&device, ctx.cancel_flag());
        let resp = self.open_dlna_stream(&uri, core_http_port).await?;
        let track = Track {
            source: Source::Dlna,
            id: uri,
            title: if title.is_empty() {
                "DLNA Audio".into()
            } else {
                title
            },
            artist,
            binding: format!("dlna:{core_http_port}"),
        };
        self.start(device, vec![track], 0, start_ms, resp, &ctx)
            .await
    }

    async fn open_dlna_stream(
        &self,
        uri: &str,
        core_http_port: u16,
    ) -> Result<reqwest::Response, (String, String)> {
        let allow_loopback = self.store.allows_loopback_public();
        let opts = crate::tool::http::GuardedStreamOptions {
            initial_url: uri.trim(),
            initial_policy: crate::tool::http::OutboundPolicy::PublicOrLan { allow_loopback },
            allow_loopback,
            core_http_port,
            max_hops: 5,
            auth_headers: Vec::new(),
            extra_headers: vec![
                (reqwest::header::ACCEPT, "*/*".into()),
                (reqwest::header::USER_AGENT, "HomeMate-DLNA/1.0".into()),
            ],
        };
        crate::tool::http::open_guarded_stream(
            &self.story_stream_client,
            &self.public_stream_client,
            &opts,
        )
        .await
        .map_err(|err| match err {
            crate::tool::http::GuardedStreamError::InvalidUrl(e) => {
                ("DLNA_INVALID_URL".to_string(), e)
            }
            crate::tool::http::GuardedStreamError::Transport(e) => {
                ("DLNA_HTTP".to_string(), format!("取流失败：{e}"))
            }
            crate::tool::http::GuardedStreamError::MissingRedirectLocation => {
                ("DLNA_HTTP".into(), "重定向缺少 Location".into())
            }
            crate::tool::http::GuardedStreamError::TooManyRedirects { .. } => {
                ("DLNA_HTTP".into(), "音频流重定向次数过多".into())
            }
            crate::tool::http::GuardedStreamError::HttpStatus(resp) => (
                "DLNA_HTTP".to_string(),
                format!("音频源返回 HTTP {}", resp.status().as_u16()),
            ),
        })
    }

    pub(crate) async fn start_radio(
        self: &Arc<Self>,
        device: String,
        tracks: Vec<Track>,
        index: usize,
        ctx: &ToolCtx,
    ) -> Result<(String, Evidence, String), (String, String)> {
        let Some(track) = tracks.get(index).cloned() else {
            return Err(("RADIO_NOT_FOUND".into(), "没有可播放的电台".into()));
        };
        self.register_control(&device, ctx.cancel_flag());
        let resp = self.open_radio_stream(&track).await?;
        self.start(device, tracks, index, 0, resp, ctx).await
    }

    async fn open_radio_stream(
        &self,
        track: &Track,
    ) -> Result<reqwest::Response, (String, String)> {
        let svc = crate::config::ConfigService::new(self.store.clone());
        let cfg = svc
            .personal_endpoint(crate::config::RADIO_KEY)
            .unwrap_or_default();
        if !cfg.is_ready() {
            return Err(("RADIO_UNCONFIGURED".into(), "电台服务未配置".into()));
        }
        let expected_binding = format!("radio|{}", cfg.url.trim_end_matches('/'));
        if track.binding != expected_binding {
            return Err((
                "RADIO_BINDING_MISMATCH".into(),
                "电台服务配置已变更，请重新点播".into(),
            ));
        }
        if track.id.is_empty()
            || track.id.contains("..")
            || track
                .id
                .chars()
                .any(|c| matches!(c, '/' | '\\' | '?' | '#') || c.is_whitespace() || c.is_control())
        {
            return Err(("RADIO_INVALID_ID".into(), "无效的电台 ID".into()));
        }
        let url = format!(
            "{}/v1/stream/{}?format=mp3",
            cfg.url.trim_end_matches('/'),
            track.id
        );
        if let Err(e) =
            crate::tool::http::validate_news_url(&url, self.store.allows_loopback_public())
        {
            return Err(("INVALID_URL".into(), e.to_string()));
        }
        let mut req = self.story_stream_client.get(&url);
        if let Ok(Some(tok)) = svc.personal_token(crate::config::RADIO_TOKEN_SECRET) {
            if !tok.trim().is_empty() {
                req = req.bearer_auth(tok.trim());
            }
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ("RADIO_STREAM_ERROR".into(), format!("电台取流失败：{e}")))?;
        if !resp.status().is_success() {
            return Err((
                "RADIO_STREAM_ERROR".into(),
                format!("电台 HTTP 错误：{}", resp.status().as_u16()),
            ));
        }
        Ok(resp)
    }

    /// Open the stream for `tracks[index]` and start it at `start_ms`.
    async fn play_index_with_repeat(
        self: &Arc<Self>,
        device: String,
        tracks: Vec<Track>,
        index: usize,
        start_ms: u64,
        cancel: Arc<std::sync::atomic::AtomicBool>,
        repeat: RepeatMode,
    ) -> Result<(String, Evidence, String), (String, String)> {
        self.play_index_with_repeat_guarded(device, tracks, index, start_ms, cancel, repeat, None)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn play_index_with_repeat_guarded(
        self: &Arc<Self>,
        device: String,
        tracks: Vec<Track>,
        index: usize,
        start_ms: u64,
        cancel: Arc<std::sync::atomic::AtomicBool>,
        repeat: RepeatMode,
        repeat_guard: Option<(u64, String)>,
    ) -> Result<(String, Evidence, String), (String, String)> {
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(("CANCELLED".into(), "播放已撤销".into()));
        }
        let Some(track) = tracks.get(index).cloned() else {
            return Err(("MUSIC_NO_NEXT".into(), "没有下一首了".into()));
        };
        let (resp, effective_start_ms) = match track.source {
            Source::Story => (self.open_story_stream(&track).await?, start_ms),
            Source::Radio => (self.open_radio_stream(&track).await?, 0),
            Source::Dlna => {
                let port = track
                    .binding
                    .strip_prefix("dlna:")
                    .and_then(|p| p.parse::<u16>().ok())
                    .unwrap_or(8930);
                let resp = self.open_dlna_stream(&track.id, port).await?;
                let eff = if resp.content_length().is_none() {
                    0
                } else {
                    start_ms
                };
                (resp, eff)
            }
            Source::Sendspin => {
                return Err((
                    "SENDSPIN_PUSH_ONLY".into(),
                    "Sendspin 推流由服务端驱动，不支持本地重新拉流".into(),
                ));
            }
            Source::Library | Source::Online => {
                let (cfg, secrets) = self
                    .ready()
                    .map_err(|e| (e.code().to_string(), describe(&e)))?;
                let r = self
                    .open_track_stream(&cfg, &secrets, &track)
                    .await
                    .map_err(|e| {
                        self.note(
                            "music_stream_rejected",
                            json!({
                                "device": device,
                                "source": track.source.as_str(),
                                "id": track.id,
                                "title": track.title,
                                "code": e.code(),
                                "cause": e.diagnostic_detail().unwrap_or_else(|| e.code().to_string()),
                            }),
                        );
                        (e.code().to_string(), format!("取流失败：{}", describe(&e)))
                    })?;
                (r, start_ms)
            }
        };
        let ctx = ToolCtx::new(format!("voice:{device}"), crate::id::next("C"), cancel);
        self.start_with_repeat_guarded(
            device,
            tracks,
            index,
            effective_start_ms,
            resp,
            &ctx,
            repeat,
            repeat_guard,
        )
        .await
    }

    /// The "current controllable object" resolver: an explicit target wins;
    /// otherwise media (foreground) over a program bookmark; both present =
    /// ask (a wrong guess stops the wrong thing). Program presence comes from
    /// the voice pipeline, which owns the bookmarks.
    fn resolve_target(
        &self,
        device: &str,
        explicit: Option<&str>,
    ) -> Result<&'static str, MusicError> {
        let media = self.media_present(device);
        let program = self
            .voice()
            .map(|v| v.program_controllable(device))
            .unwrap_or(false);
        match explicit.map(str::trim).filter(|t| !t.is_empty()) {
            Some("media") => {
                if media {
                    Ok("media")
                } else {
                    Err(MusicError::NoMedia)
                }
            }
            Some("program") => {
                if program {
                    Ok("program")
                } else {
                    Err(MusicError::NoProgram)
                }
            }
            Some(_) => Err(MusicError::AmbiguousTarget),
            None => {
                // 前台媒体 first: a song that is PLAYING is what the person
                // is hearing, even when a story bookmark exists. Two things
                // that are both only-paused cannot be told apart, so ask.
                let playing = self
                    .live_session(device)
                    .map(|s| s.state == MediaState::Playing)
                    .unwrap_or(false);
                match (media, program) {
                    (true, true) if !playing => Err(MusicError::AmbiguousTarget),
                    (true, _) => Ok("media"),
                    (false, true) => Ok("program"),
                    (false, false) => Err(MusicError::NothingToControl),
                }
            }
        }
    }

    /// One control action, resolved and executed. Returns the fact the core
    /// will speak; the model never phrases these.
    pub async fn control(
        self: &Arc<Self>,
        device: &str,
        action: &str,
        target: Option<&str>,
    ) -> Result<ControlOutcome, MusicError> {
        self.control_with_cancel(
            device,
            action,
            target,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            None,
        )
        .await
    }

    /// Call synchronously when a control is accepted, before spawning work.
    pub fn register_control(&self, device: &str, cancel: Arc<std::sync::atomic::AtomicBool>) {
        let mut controls = crate::lock_or_recover(&self.controls, "music.controls");
        let tokens = controls.entry(device.into()).or_default();
        tokens.retain(|t| t.strong_count() != 0);
        tokens.push(Arc::downgrade(&cancel));
    }

    /// `keep_task`: the CALLER's turn, when a tool is asking (contract v2 #3).
    /// A program stop must not cancel the turn that requested it, or the fact
    /// it is about to say is never spoken. `None` = the person's own control
    /// (voice path), which keeps the full stop semantics.
    pub async fn control_with_cancel(
        self: &Arc<Self>,
        device: &str,
        action: &str,
        target: Option<&str>,
        cancel: Arc<std::sync::atomic::AtomicBool>,
        keep_task: Option<&str>,
    ) -> Result<ControlOutcome, MusicError> {
        self.control_with_mode(device, action, target, None, cancel, keep_task)
            .await
    }

    pub async fn control_with_mode(
        self: &Arc<Self>,
        device: &str,
        action: &str,
        target: Option<&str>,
        mode: Option<&str>,
        cancel: Arc<std::sync::atomic::AtomicBool>,
        keep_task: Option<&str>,
    ) -> Result<ControlOutcome, MusicError> {
        self.register_control(device, cancel.clone());
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(MusicError::NotAvailable);
        }
        let resolved = self.resolve_target(device, target)?;
        match (resolved, action) {
            ("media", "pause") => {
                let session = self.live_session(device).ok_or(MusicError::NoMedia)?;
                if session.state == MediaState::Paused {
                    return Ok(ControlOutcome::media(
                        "pause",
                        session
                            .current()
                            .map(|t| t.title.clone())
                            .unwrap_or_default(),
                        "已经是暂停的".into(),
                        Evidence::Observed,
                        false,
                        "media",
                    )
                    .into_no_op());
                }
                let (title, _pos, outcome, had_play) =
                    Self::pause_and_wait(self, device, "tool", &cancel).await?;
                if !had_play {
                    let mut out = ControlOutcome::media(
                        "pause",
                        title,
                        String::new(),
                        Evidence::Observed,
                        false,
                        "media",
                    )
                    .into_no_op();
                    out.stop_outcome = Some(outcome);
                    return Ok(out);
                }
                let confirmed = outcome.confirmed();
                let out = ControlOutcome::media(
                    "pause",
                    title,
                    if confirmed {
                        "设备已停稳"
                    } else {
                        "停止请求已发出，设备没有回报停稳"
                    }
                    .into(),
                    if confirmed {
                        Evidence::DeviceConfirmed
                    } else {
                        Evidence::Unknown
                    },
                    confirmed,
                    "media",
                );
                Ok(out.with_stop_outcome(outcome))
            }
            ("media", "resume") => {
                let session = self.live_session(device).ok_or(MusicError::NoMedia)?;
                if session.state == MediaState::Playing {
                    return Ok(ControlOutcome::media(
                        "play",
                        session
                            .current()
                            .map(|t| t.title.clone())
                            .unwrap_or_default(),
                        "已经在播放".into(),
                        Evidence::DeviceConfirmed,
                        true,
                        "media",
                    )
                    .into_no_op());
                }
                let index = session.index;
                let position = session.position_ms;
                let tracks = session.tracks.clone();
                let repeat = session.repeat;
                if tracks
                    .get(index)
                    .is_some_and(|t| t.source == Source::Sendspin)
                {
                    self.emit_media_state_with_reason(
                        device,
                        Source::Sendspin,
                        MediaStateEventKind::Resumed,
                        Some("voice_resume"),
                    );
                    return Ok(ControlOutcome::media(
                        "resume",
                        tracks
                            .get(index)
                            .map(|t| t.title.clone())
                            .unwrap_or_default(),
                        "已向 Sendspin 服务端请求继续播放".into(),
                        Evidence::Sent,
                        true,
                        "media",
                    ));
                }
                let (play_id, evidence, detail) = self
                    .play_index_with_repeat(
                        device.to_string(),
                        tracks.clone(),
                        index,
                        position,
                        cancel,
                        repeat,
                    )
                    .await
                    .map_err(|(code, detail)| {
                        self.note(
                            "media_resume_failed",
                            json!({ "device": device, "code": code, "detail": detail }),
                        );
                        MusicError::NotAvailable
                    })?;
                let confirmed = matches!(evidence, Evidence::DeviceConfirmed | Evidence::Sent);
                Ok(ControlOutcome::media(
                    "resume",
                    tracks
                        .get(index)
                        .map(|t| t.title.clone())
                        .unwrap_or_default(),
                    format!("{detail}; play_id={play_id}"),
                    evidence,
                    confirmed,
                    "media",
                ))
            }
            ("media", "next") => {
                let session = self.live_session(device).ok_or(MusicError::NoMedia)?;
                let next = if session.index + 1 < session.tracks.len() {
                    session.index + 1
                } else if session.repeat == RepeatMode::All && !session.tracks.is_empty() {
                    0
                } else {
                    return Err(MusicError::NoNext);
                };
                // A new track supersedes whatever is playing; the device's
                // `barge_in: stop_current` does the actual switch.
                let tracks = session.tracks.clone();
                let repeat = session.repeat;
                let (play_id, evidence, detail) = self
                    .play_index_with_repeat(
                        device.to_string(),
                        tracks.clone(),
                        next,
                        0,
                        cancel,
                        repeat,
                    )
                    .await
                    .map_err(|(code, detail)| {
                        self.note(
                            "media_next_failed",
                            json!({ "device": device, "code": code, "detail": detail }),
                        );
                        MusicError::NotAvailable
                    })?;
                let confirmed = matches!(evidence, Evidence::DeviceConfirmed | Evidence::Sent);
                Ok(ControlOutcome::media(
                    "play",
                    tracks
                        .get(next)
                        .map(|t| t.title.clone())
                        .unwrap_or_default(),
                    format!("{detail}; play_id={play_id}"),
                    evidence,
                    confirmed,
                    "media",
                ))
            }
            ("media", "previous") => {
                let session = self.live_session(device).ok_or(MusicError::NoMedia)?;
                if session.tracks.is_empty() {
                    return Err(MusicError::NoMedia);
                }
                let prev = if session.index > 0 {
                    session.index - 1
                } else if session.repeat == RepeatMode::All {
                    session.tracks.len() - 1
                } else {
                    0
                };
                let tracks = session.tracks.clone();
                let repeat = session.repeat;
                let (play_id, evidence, detail) = self
                    .play_index_with_repeat(
                        device.to_string(),
                        tracks.clone(),
                        prev,
                        0,
                        cancel,
                        repeat,
                    )
                    .await
                    .map_err(|(code, detail)| {
                        self.note(
                            "media_previous_failed",
                            json!({ "device": device, "code": code, "detail": detail }),
                        );
                        MusicError::NotAvailable
                    })?;
                let confirmed = matches!(evidence, Evidence::DeviceConfirmed | Evidence::Sent);
                Ok(ControlOutcome::media(
                    "play",
                    tracks
                        .get(prev)
                        .map(|t| t.title.clone())
                        .unwrap_or_default(),
                    format!("{detail}; play_id={play_id}"),
                    evidence,
                    confirmed,
                    "media",
                ))
            }
            ("media", "stop") => {
                let (title, outcome, had_play) = self
                    .stop_and_wait(device, "tool", &cancel)
                    .await
                    .ok_or(MusicError::NoMedia)?;
                if !had_play {
                    let mut out = ControlOutcome::media(
                        "stop",
                        title,
                        String::new(),
                        Evidence::Observed,
                        false,
                        "media",
                    )
                    .into_no_op();
                    out.stop_outcome = Some(outcome);
                    return Ok(out);
                }
                let confirmed = outcome.confirmed();
                let out = ControlOutcome::media(
                    "stop",
                    title,
                    if confirmed {
                        "设备已停稳，会话已丢弃"
                    } else {
                        "停止请求已发出，设备没有回报停稳"
                    }
                    .into(),
                    if confirmed {
                        Evidence::DeviceConfirmed
                    } else {
                        Evidence::Unknown
                    },
                    confirmed,
                    "media",
                );
                Ok(out.with_stop_outcome(outcome))
            }
            ("program", "pause") => {
                let voice = self.voice().ok_or(MusicError::NoProgram)?;
                let paused =
                    voice.pause_program_with_cancel(device, "music_control", Some(&cancel));
                if !paused {
                    return Err(MusicError::NoProgram);
                }
                Ok(ControlOutcome::media(
                    "pause",
                    "当前内容".into(),
                    "书签保留，说继续接着讲".into(),
                    Evidence::Sent,
                    true,
                    "program",
                ))
            }
            ("program", "resume") => {
                let voice = self.voice().ok_or(MusicError::NoProgram)?;
                if !voice.resume_program_with_cancel(device, &cancel) {
                    return Err(MusicError::NoProgram);
                }
                Ok(ControlOutcome::media(
                    "resume",
                    "当前内容".into(),
                    "从书签继续".into(),
                    Evidence::Sent,
                    true,
                    "program",
                ))
            }
            ("program", "stop") => {
                let voice = self.voice().ok_or(MusicError::NoProgram)?;
                // Contract v2 #3 (2026-11-16): stop the content, not the turn
                // that asked. The person's 「停止播放」 still goes through the
                // full stop (epoch bump + request cancel); this tool must not
                // cancel its own answer, or the fact it is about to say is
                // never spoken (dot2-b 08:31:10).
                if !voice.stop_program_for_tool(device, keep_task, &cancel) {
                    return Err(MusicError::NotAvailable);
                }
                Ok(ControlOutcome::media(
                    "stop",
                    "当前内容".into(),
                    "已丢弃，不保留续播".into(),
                    Evidence::Sent,
                    true,
                    "program",
                ))
            }
            ("media", "repeat") => {
                let session = self.live_session(device).ok_or(MusicError::NoMedia)?;
                match session.current().map(|t| t.source) {
                    Some(Source::Radio) => return Err(MusicError::RepeatUnsupportedRadio),
                    Some(Source::Library | Source::Online) => {}
                    _ => return Err(MusicError::RepeatUnsupported),
                }
                let Some(repeat) = mode.and_then(RepeatMode::parse) else {
                    return Err(MusicError::InvalidRepeatMode);
                };
                let title = {
                    let mut m = crate::lock_or_recover(&self.media, "music.media");
                    let s = m.get_mut(device).ok_or(MusicError::NoMedia)?;
                    s.repeat = repeat;
                    s.updated_ms = crate::id::now_ms();
                    s.current().map(|t| t.title.clone()).unwrap_or_default()
                };
                self.note(
                    "media_repeat_changed",
                    json!({ "device": device, "repeat": repeat.as_str(), "title": title }),
                );
                Ok(ControlOutcome::media(
                    "repeat",
                    title,
                    format!("已设为{}", repeat.label_zh()),
                    Evidence::Observed,
                    true,
                    "media",
                )
                .with_repeat(repeat))
            }
            // 下一首 / 上一首 are queue operations; a program has no queue.
            ("program", "next" | "previous") => Err(MusicError::NoMedia),
            ("program", "repeat") => Err(MusicError::RepeatUnsupported),
            _ => Err(MusicError::NotAvailable),
        }
    }
}

/// What one `music.control` call did, in the shape the fact renderer needs.
#[derive(Debug, Clone)]
pub struct ControlOutcome {
    pub action: String,
    pub subject: String,
    pub detail: String,
    pub evidence: Evidence,
    pub confirmed: bool,
    pub target: &'static str,
    pub no_op: bool,
    pub stop_outcome: Option<StopOutcome>,
    pub repeat: Option<RepeatMode>,
}

impl ControlOutcome {
    fn with_stop_outcome(mut self, outcome: StopOutcome) -> Self {
        if let StopOutcome::Failed { reason } | StopOutcome::Unknown { reason } = &outcome {
            self.detail = format!("{}；{}", self.detail, reason);
        }
        self.stop_outcome = Some(outcome);
        self
    }
    fn with_repeat(mut self, repeat: RepeatMode) -> Self {
        self.repeat = Some(repeat);
        self
    }
    fn into_no_op(mut self) -> Self {
        self.no_op = true;
        self.confirmed = false;
        self.evidence = Evidence::Observed;
        if self.detail.trim().is_empty() {
            self.detail = "没有活动播放；仅更新本地会话，没有设备停稳回执".into();
        }
        self
    }
    fn media(
        action: &str,
        title: String,
        detail: String,
        evidence: Evidence,
        confirmed: bool,
        target: &'static str,
    ) -> Self {
        let subject = if title.trim().is_empty() {
            "音乐".to_string()
        } else if target == "media" {
            format!("《{}》", title.trim())
        } else {
            title
        };
        Self {
            action: action.to_string(),
            subject,
            detail,
            evidence,
            confirmed,
            target,
            no_op: false,
            stop_outcome: None,
            repeat: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn runtime() -> Arc<MusicRuntime> {
        let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
        MusicRuntime::new(store, crate::gateway::DeviceHub::new())
    }

    fn paused_at(updated_ms: u64) -> MediaSession {
        MediaSession {
            tracks: vec![Track {
                source: Source::Library,
                id: "t1".into(),
                title: "晴天".into(),
                artist: "周杰伦".into(),
                binding: "lib".into(),
            }],
            index: 0,
            state: MediaState::Paused,
            position_ms: 8_000,
            play_id: None,
            started_ms: updated_ms,
            base_ms: 0,
            updated_ms,
            repeat: RepeatMode::Off,
        }
    }

    /// `media_session` is a READ: an expired paused session reads as idle but
    /// stays in the map, and no `media_session_expired` note is emitted (the
    /// eviction sweep owns both).
    #[test]
    fn peeking_an_expired_paused_session_returns_none_without_mutating_state() {
        let music = runtime();
        let notes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = notes.clone();
        music.set_event_sink(Arc::new(move |kind: &str, _| {
            sink.lock().unwrap().push(kind.to_string());
        }));
        let dev = "dot2-d";
        let expired_at = crate::id::now_ms() - MEDIA_SESSION_TTL_MS - 1_000;
        music.seed_media_session_for_test(dev, paused_at(expired_at));

        assert!(
            music.media_session(dev).is_none(),
            "an expired paused session must read as idle"
        );
        assert!(
            music.peek_live_session(dev).is_none(),
            "the peek must apply the same TTL filter"
        );
        assert!(
            crate::lock_or_recover(&music.media, "music.media").contains_key(dev),
            "the peek must not evict: activation/rollback still needs the record"
        );
        assert!(
            notes
                .lock()
                .unwrap()
                .iter()
                .all(|k| k != "media_session_expired"),
            "the peek must not emit media_session_expired: {:?}",
            notes.lock().unwrap()
        );
        // A still-fresh paused session is visible to both readers.
        music.seed_media_session_for_test(dev, paused_at(crate::id::now_ms()));
        assert!(music.media_session(dev).is_some());
        assert!(music.peek_live_session(dev).is_some());
    }

    #[test]
    fn media_pause_in_flight_is_side_effect_free_and_time_bounded() {
        let music = runtime();
        let notes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = notes.clone();
        music.set_event_sink(Arc::new(move |kind: &str, _| {
            sink.lock().unwrap().push(kind.to_string());
        }));
        let dev = "dot2-d";
        let now = crate::id::now_ms();

        let expired_at = now - MEDIA_SESSION_TTL_MS - 1_000;
        music.seed_media_session_for_test(dev, paused_at(expired_at));
        assert!(!music.media_pause_in_flight(dev, now));
        assert!(crate::lock_or_recover(&music.media, "music.media").contains_key(dev));
        assert!(notes.lock().unwrap().is_empty());

        music.seed_media_session_for_test(dev, paused_at(now));
        assert!(music.media_pause_in_flight(dev, now + 2_500));
        assert!(
            !music.media_pause_in_flight(dev, now + MusicRuntime::MEDIA_PAUSE_FLUSH_WINDOW_MS + 1)
        );

        let mut playing = paused_at(now);
        playing.state = MediaState::Playing;
        music.seed_media_session_for_test(dev, playing);
        assert!(!music.media_pause_in_flight(dev, now + 100));
    }

    #[tokio::test]
    async fn p2_2_control_outcome_into_no_op_preserves_specific_detail_and_honest_no_active_play() {
        let music = runtime();
        let dev = "dot2-d";
        let now = crate::id::now_ms();

        // 1. Pausing an already-paused session preserves specific detail "已经是暂停的".
        music.seed_media_session_for_test(dev, paused_at(now));
        let paused_again = music.control(dev, "pause", Some("media")).await.unwrap();
        assert!(paused_again.no_op);
        assert_eq!(paused_again.detail, "已经是暂停的");

        // 2. Stopping when session is paused (had_play == false) reports honest no-active-play
        //    detail rather than falsely claiming "停止请求已发出".
        let stopped_idle = music.control(dev, "stop", Some("media")).await.unwrap();
        assert!(stopped_idle.no_op);
        assert_eq!(
            stopped_idle.detail,
            "没有活动播放；仅更新本地会话，没有设备停稳回执"
        );
        assert!(!stopped_idle.detail.contains("停止请求已发出"));

        // 3. Pausing a Playing session whose play_id is None (had_play == false) also reports honest no-op.
        let mut ghost_playing = paused_at(now);
        ghost_playing.state = MediaState::Playing;
        ghost_playing.play_id = None;
        music.seed_media_session_for_test(dev, ghost_playing);
        let paused_ghost = music.control(dev, "pause", Some("media")).await.unwrap();
        assert!(paused_ghost.no_op);
        assert_eq!(
            paused_ghost.detail,
            "没有活动播放；仅更新本地会话，没有设备停稳回执"
        );
        assert!(!paused_ghost.detail.contains("停止请求已发出"));
    }

    fn story_paused_at(updated_ms: u64) -> MediaSession {
        MediaSession {
            tracks: vec![Track {
                source: Source::Story,
                id: "ep-3".into(),
                title: "睡前故事".into(),
                artist: "story-svc".into(),
                binding: "story".into(),
            }],
            index: 0,
            state: MediaState::Paused,
            position_ms: 4_000,
            play_id: None,
            started_ms: updated_ms,
            base_ms: 0,
            updated_ms,
            repeat: RepeatMode::Off,
        }
    }

    /// P2-1 regression: the persisted story row is ONE map for every device.
    /// Two threads racing its read-modify-write critical sections (a pause
    /// persisting one device while a stop removes another) must never lose a
    /// sibling device's update: the final map is a complete outcome — both
    /// rows, or the surviving device's row after the terminal removal.
    #[test]
    fn racing_story_persist_and_remove_never_loses_a_sibling_device_row() {
        let music = runtime();
        let now = crate::id::now_ms();
        for dev in ["dev-a", "dev-b"] {
            music.seed_media_session_for_test(dev, story_paused_at(now));
        }
        let rounds = 40u32;

        // Phase 1 — insert vs insert: racing persists must leave BOTH rows.
        let m1 = music.clone();
        let t1 = std::thread::spawn(move || {
            for i in 0..rounds {
                m1.seed_media_session_for_test("dev-a", story_paused_at(now + i as u64));
                m1.persist_story_session("dev-a");
            }
        });
        let m2 = music.clone();
        let t2 = std::thread::spawn(move || {
            for i in 0..rounds {
                m2.seed_media_session_for_test("dev-b", story_paused_at(now + i as u64));
                m2.persist_story_session("dev-b");
            }
        });
        t1.join().unwrap();
        t2.join().unwrap();
        let map = music.story_progress_all();
        assert!(
            map.contains_key("dev-a") && map.contains_key("dev-b"),
            "lost update: racing persists must leave BOTH rows, got {map:?}"
        );

        // Phase 2 — remove vs persist: the terminal removal takes effect, but
        // it must never resurrect a stale map that drops dev-a's row.
        let m3 = music.clone();
        let t3 = std::thread::spawn(move || {
            for i in 0..rounds {
                m3.seed_media_session_for_test("dev-a", story_paused_at(now + i as u64));
                m3.persist_story_session("dev-a");
            }
        });
        let m4 = music.clone();
        let t4 = std::thread::spawn(move || {
            m4.story_progress_remove("dev-b");
        });
        t3.join().unwrap();
        t4.join().unwrap();
        let map = music.story_progress_all();
        assert!(
            map.contains_key("dev-a"),
            "lost update: dev-a's persisted row must survive the sibling remove, got {map:?}"
        );
        assert!(
            !map.contains_key("dev-b"),
            "terminal remove must keep dev-b gone, got {map:?}"
        );
    }
}
