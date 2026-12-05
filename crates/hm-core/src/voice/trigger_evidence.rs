//! Contract v0.33: trigger evidence — a size-bounded recording of the uplink
//! audio around every keyword hit, plus level statistics.
//!
//! Why: on 2026-12-04 an R1 playing radio paused twice on spotter hits (a
//! `你好小瑞` the gateway itself flagged self-heard, then a `暂停播放` at
//! −45 dBFS) and nothing could prove whether a person, the radio's own echo
//! or the spotter's AGC produced the audio. The gateway's logcat ring had
//! already wrapped and the core kept no PCM: the 160 ms `lead_pcm` of a VAD
//! segment is cleared by playback taint and only exists when a segment closes,
//! and an ignored keyword never opens one.
//!
//! So this is the lead-PCM idea (`PRE_ONSET_LEAD_BLOCKS` / `MicSegment::lead_pcm`
//! in `mic.rs`: a bounded ring of blocks kept AHEAD of a trigger and flattened
//! when it is taken) with its own budget and none of the VAD state machine:
//!
//! - every uplink block reaches the ring FIRST, before the self-echo / barge /
//!   mute gates, for the same reason the diagnostic mic capture does;
//! - at a keyword hit the ring is frozen as the PRE-hit part, and the audio
//!   that follows is appended until the budget or the post-hit window ends;
//! - the recording is at most [`BUDGET_SECONDS`] of audio. With a continuous
//!   uplink that is the two seconds ending at the hit — which is where the
//!   phrase is, because a spotter fires only after the phrase plus its lag.
//!
//! What it is NOT: persisted. Recordings live in core memory only
//! ([`KEEP`] newest) and are readable through `/api/v0/voice/events`; a core
//! restart loses them. The trace keeps the level statistics and the outcome,
//! so the journal alone still says what was decided — just not what it sounded
//! like.

use serde_json::{json, Value};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Audio one recording may hold (seconds, mono s16 at the uplink rate).
const BUDGET_SECONDS: u64 = 2;
/// After the hit, audio is still appended until this much wall time has
/// passed since the hit — and only while the budget lasts.
pub(crate) const POST_HIT_WINDOW_MS: u64 = 800;
/// A block that reached the core earlier than this before the hit is not
/// "around the hit": it is what the uplink last carried before it was gated
/// shut. Without this rule a shortcut word sent without a preroll flush would
/// be "explained" by minutes-old audio.
const STALE_BLOCK_MS: u64 = 3_000;
/// Recordings kept in memory, newest win: at most `16 × 2 s × 32 KiB/s` = 1 MiB.
pub(crate) const KEEP: usize = 16;

struct Block {
    fed_at: Instant,
    pcm: Vec<i16>,
    db: f32,
}

/// One keyword hit whose post-hit audio is still being collected.
struct OpenCapture {
    id: String,
    device: String,
    keyword: String,
    keyword_ts: u64,
    hit_ms: u64,
    sample_rate: u32,
    seal_at: Instant,
    max_samples: usize,
    pre: Vec<i16>,
    pre_levels: Vec<f32>,
    post: Vec<i16>,
    post_levels: Vec<f32>,
    /// What the core decided (set by the keyword handler once it is terminal).
    outcome: Option<Value>,
}

/// Per-device ring: the rolling pre-hit window plus at most one open capture.
#[derive(Default)]
pub(crate) struct TriggerRing {
    sample_rate: u32,
    blocks: VecDeque<Block>,
    samples: usize,
    open: Option<OpenCapture>,
}

/// A finished recording.
pub(crate) struct TriggerRecording {
    id: String,
    device: String,
    keyword: String,
    keyword_ts: u64,
    hit_ms: u64,
    sample_rate: u32,
    pre_levels: Option<(usize, f32, f32, f32, f32)>,
    post_levels: Option<(usize, f32, f32, f32, f32)>,
    outcome: Option<Value>,
    pre_samples: usize,
    pcm: Vec<i16>,
}

fn max_samples(sample_rate: u32) -> usize {
    sample_rate.max(1) as usize * BUDGET_SECONDS as usize
}

impl TriggerRing {
    /// Offer one uplink block. Returns a finished recording exactly when this
    /// block completed (or arrived after the window of) the open capture.
    pub(crate) fn push(
        &mut self,
        pcm: &[i16],
        sample_rate: u32,
        now: Instant,
    ) -> Option<TriggerRecording> {
        if self.sample_rate != sample_rate {
            // A rate change invalidates the rolling window. An open capture
            // keeps its own rate; post-hit audio at another rate is skipped.
            self.blocks.clear();
            self.samples = 0;
            self.sample_rate = sample_rate;
        }
        let db = crate::mic::block_db(pcm);
        let cap = max_samples(sample_rate);
        self.blocks.push_back(Block {
            fed_at: now,
            pcm: pcm.to_vec(),
            db,
        });
        self.samples += pcm.len();
        while self.samples > cap {
            match self.blocks.pop_front() {
                Some(b) => self.samples = self.samples.saturating_sub(b.pcm.len()),
                None => break,
            }
        }
        let open = self.open.as_mut()?;
        if now < open.seal_at {
            if open.sample_rate == 0 {
                open.sample_rate = sample_rate;
                open.max_samples = max_samples(sample_rate);
            }
            if open.sample_rate == sample_rate {
                let used = open.pre.len() + open.post.len();
                if used < open.max_samples {
                    let take = (open.max_samples - used).min(pcm.len());
                    open.post.extend_from_slice(&pcm[..take]);
                    open.post_levels.push(db);
                    if open.pre.len() + open.post.len() < open.max_samples {
                        return None;
                    }
                }
            }
        }
        self.seal()
    }

    /// A keyword hit arrived. Freezes the recent uplink as the pre-hit part
    /// and starts collecting what follows. Returns the evidence id and, if a
    /// previous hit on this device was still collecting, its recording.
    pub(crate) fn begin(
        &mut self,
        device: &str,
        keyword: &str,
        keyword_ts: u64,
        hit_ms: u64,
        now: Instant,
    ) -> (String, Option<TriggerRecording>) {
        let previous = self.seal();
        // `None` (the hit came less than `STALE_BLOCK_MS` after the process
        // started): nothing can be older than that, so nothing is stale.
        let stale = now.checked_sub(Duration::from_millis(STALE_BLOCK_MS));
        while self
            .blocks
            .front()
            .is_some_and(|b| stale.is_some_and(|s| b.fed_at < s))
        {
            if let Some(b) = self.blocks.pop_front() {
                self.samples = self.samples.saturating_sub(b.pcm.len());
            }
        }
        let mut pre = Vec::with_capacity(self.samples);
        let mut pre_levels = Vec::with_capacity(self.blocks.len());
        for b in &self.blocks {
            pre.extend_from_slice(&b.pcm);
            pre_levels.push(b.db);
        }
        let id = crate::id::next("TE");
        self.open = Some(OpenCapture {
            id: id.clone(),
            device: device.to_string(),
            keyword: keyword.to_string(),
            keyword_ts,
            hit_ms,
            sample_rate: self.sample_rate,
            seal_at: now + Duration::from_millis(POST_HIT_WINDOW_MS),
            max_samples: max_samples(self.sample_rate),
            pre,
            pre_levels,
            post: Vec::new(),
            post_levels: Vec::new(),
            outcome: None,
        });
        (id, previous)
    }

    /// Record what the core decided about the open hit.
    pub(crate) fn set_outcome(&mut self, outcome: Value) {
        if let Some(open) = self.open.as_mut() {
            open.outcome = Some(outcome);
        }
    }

    /// Seal the open capture once its post-hit window has passed — the path
    /// taken when no further audio arrives (a gated uplink, a muted device).
    pub(crate) fn seal_expired(&mut self, now: Instant) -> Option<TriggerRecording> {
        if self.open.as_ref().is_some_and(|o| now >= o.seal_at) {
            self.seal()
        } else {
            None
        }
    }

    /// Seal the open capture regardless of its window — the device went
    /// offline, so no more audio will complete it.
    pub(crate) fn finish(&mut self) -> Option<TriggerRecording> {
        self.seal()
    }

    fn seal(&mut self) -> Option<TriggerRecording> {
        let open = self.open.take()?;
        let pre_samples = open.pre.len();
        Some(TriggerRecording {
            id: open.id,
            device: open.device,
            keyword: open.keyword,
            keyword_ts: open.keyword_ts,
            hit_ms: open.hit_ms,
            sample_rate: open.sample_rate,
            pre_levels: crate::mic::stats_of(&open.pre_levels),
            post_levels: crate::mic::stats_of(&open.post_levels),
            outcome: open.outcome,
            pre_samples,
            pcm: open.pre.into_iter().chain(open.post).collect(),
        })
    }
}

impl TriggerRecording {
    fn levels(v: Option<(usize, f32, f32, f32, f32)>) -> Value {
        match v {
            Some((count, min, mean, p95, max)) => {
                json!({ "blocks": count, "min_db": min, "mean_db": mean, "p95_db": p95, "max_db": max })
            }
            None => Value::Null,
        }
    }

    fn id(&self) -> &str {
        &self.id
    }

    /// Everything but the audio — what the trace keeps.
    pub(crate) fn summary(&self) -> Value {
        let rate = self.sample_rate.max(1) as u64;
        json!({
            "id": self.id,
            "device": self.device,
            "keyword": self.keyword,
            "keyword_ts": self.keyword_ts,
            "hit_ms": self.hit_ms,
            "sample_rate": self.sample_rate,
            "pre_ms": self.pre_samples as u64 * 1000 / rate,
            "post_ms": (self.pcm.len() - self.pre_samples) as u64 * 1000 / rate,
            "pre_levels": Self::levels(self.pre_levels),
            "post_levels": Self::levels(self.post_levels),
            "outcome": self.outcome,
            "bytes": self.pcm.len() * 2,
        })
    }

    /// The recording with its audio: mono s16le, the pre-hit part first.
    pub(crate) fn full(&self) -> Value {
        use base64::Engine;
        let mut v = self.summary();
        v["format"] = json!("s16le");
        v["channels"] = json!(1);
        v["pcm_b64"] = json!(base64::engine::general_purpose::STANDARD.encode(
            self.pcm
                .iter()
                .flat_map(|s| s.to_le_bytes())
                .collect::<Vec<u8>>()
        ));
        v
    }
}

/// The trace kind that carries a recording's level statistics and outcome.
pub(crate) const EVIDENCE_EVENT: &str = "keyword_trigger_evidence";

impl super::VoicePipeline {
    /// Offer one uplink block (post-AEC mono) to the device's ring. Called
    /// FIRST in the chunk path — before the self-echo / barge / mute gates —
    /// exactly like the diagnostic mic capture, so the gates cannot shorten it.
    pub(super) fn push_trigger_evidence(&self, device: &str, mono: &[i16], sample_rate: u32) {
        let sealed = {
            let mut rings = crate::lock_or_recover(&self.trigger_rings, "voice.trigger_rings");
            rings
                .entry(device.to_string())
                .or_default()
                .push(mono, sample_rate, Instant::now())
        };
        if let Some(rec) = sealed {
            self.store_trigger_evidence(rec);
        }
    }

    /// A keyword hit was seen on `device`: open its recording. Returns the id
    /// every note about this hit refers to.
    pub(super) fn begin_trigger_evidence(
        &self,
        device: &str,
        keyword: &str,
        keyword_ts: u64,
    ) -> Option<String> {
        let (id, previous) = {
            let mut rings = crate::lock_or_recover(&self.trigger_rings, "voice.trigger_rings");
            rings.entry(device.to_string()).or_default().begin(
                device,
                keyword,
                keyword_ts,
                crate::id::now_ms(),
                Instant::now(),
            )
        };
        if let Some(rec) = previous {
            self.store_trigger_evidence(rec);
        }
        Some(id)
    }

    /// Record what the core decided about the hit that is still collecting.
    pub(super) fn finish_trigger_evidence(&self, device: &str, outcome: Option<Value>) {
        let Some(outcome) = outcome else {
            return;
        };
        if let Some(ring) =
            crate::lock_or_recover(&self.trigger_rings, "voice.trigger_rings").get_mut(device)
        {
            ring.set_outcome(outcome);
        }
    }

    /// Once per ticker: seal recordings whose post-hit window passed without
    /// further audio (a gated uplink, a muted device).
    pub(super) fn sweep_trigger_evidence(&self) {
        let sealed: Vec<_> = {
            let mut rings = crate::lock_or_recover(&self.trigger_rings, "voice.trigger_rings");
            rings
                .values_mut()
                .filter_map(|r| r.seal_expired(Instant::now()))
                .collect()
        };
        for rec in sealed {
            self.store_trigger_evidence(rec);
        }
    }

    /// The device went offline: drop its rolling window (audio from before
    /// the disconnect is not evidence for a hit after it), keep an open capture.
    pub(super) fn retire_trigger_ring(&self, device: &str) {
        let sealed = crate::lock_or_recover(&self.trigger_rings, "voice.trigger_rings")
            .remove(device)
            .and_then(|mut r| r.finish());
        if let Some(rec) = sealed {
            self.store_trigger_evidence(rec);
        }
    }

    fn store_trigger_evidence(&self, rec: TriggerRecording) {
        let summary = rec.summary();
        {
            let mut kept = crate::lock_or_recover(&self.trigger_evidence, "voice.trigger_evidence");
            while kept.len() >= KEEP {
                kept.pop_front();
            }
            kept.push_back(rec);
        }
        self.note(EVIDENCE_EVENT, summary);
    }

    /// Every retained recording, without audio (the events export lists these).
    pub fn trigger_evidence_list(&self) -> Vec<Value> {
        crate::lock_or_recover(&self.trigger_evidence, "voice.trigger_evidence")
            .iter()
            .map(|r| r.summary())
            .collect()
    }

    /// One recording with its audio. `None` = unknown id, or already evicted.
    pub fn trigger_evidence_get(&self, id: &str) -> Option<Value> {
        crate::lock_or_recover(&self.trigger_evidence, "voice.trigger_evidence")
            .iter()
            .find(|r| r.id() == id)
            .map(|r| r.full())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 16_000;
    const BLOCK: usize = 1_280; // 80 ms

    fn block(level: i16) -> Vec<i16> {
        vec![level; BLOCK]
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_recording_is_the_two_seconds_ending_at_the_hit_on_a_continuous_uplink() {
        let mut ring = TriggerRing::default();
        let t0 = Instant::now();
        // 40 blocks = 3.2 s of continuous uplink: only the newest 2 s fits.
        for i in 0..40 {
            assert!(ring
                .push(&block(100 + i as i16), RATE, t0 + ms(80 * i))
                .is_none());
        }
        let (id, previous) = ring.begin("dot2-d", "你好小瑞", 5, 1_000, t0 + ms(80 * 40));
        assert!(id.starts_with("TE"));
        assert!(previous.is_none(), "first hit: nothing was open");

        // The post-hit window is open and the budget is already full.
        let rec = ring
            .push(&block(7), RATE, t0 + ms(80 * 40 + 80))
            .expect("seals: full");
        assert_eq!(rec.pcm.len(), 2 * RATE as usize, "bounded to the budget");
        assert_eq!(
            rec.pcm[0],
            100 + 15,
            "the oldest sample is t0+1.2 s (hit - 2.0 s)"
        );
        assert_eq!(
            *rec.pcm.last().unwrap(),
            100 + 39,
            "ends at the hit: no post audio fits"
        );
        let s = rec.summary();
        assert_eq!(s["pre_ms"], 2_000u64);
        assert_eq!(s["post_ms"], 0u64);
        assert_eq!(s["pre_levels"]["blocks"], 25);
        assert!(s["post_levels"].is_null());
        assert_eq!(s["bytes"], 2 * RATE * 2);
        let b64 = rec.full()["pcm_b64"].as_str().unwrap().len();
        assert_eq!(b64, 4 * ((64_000 + 2) / 3), "base64 of 64,000 bytes");
        assert!(
            ring.seal_expired(t0 + ms(80 * 40 + 9_000)).is_none(),
            "nothing left open"
        );
    }

    #[test]
    fn a_short_preroll_is_followed_by_the_window_of_audio_after_the_hit() {
        let mut ring = TriggerRing::default();
        let t0 = Instant::now();
        // An Android-style preroll flush: 0.8 s arrives, then the hit.
        for i in 0..10 {
            ring.push(&block(500), RATE, t0 + ms(80 * i));
        }
        let (_id, _) = ring.begin("r1", "暂停播放", 9, 2_000, t0 + ms(800));
        assert!(
            ring.seal_expired(t0 + ms(800)).is_none(),
            "inside the window"
        );
        for i in 0..9 {
            assert!(ring
                .push(&block(900), RATE, t0 + ms(800 + 80 * (i + 1)))
                .is_none());
        }
        // The 800 ms window has passed: this block is not part of the hit.
        let rec = ring
            .push(&block(900), RATE, t0 + ms(800 + 80 * 10))
            .expect("sealed by the window");
        assert_eq!(rec.pcm.len(), 19 * BLOCK);
        assert_eq!(rec.summary()["pre_ms"], 800u64);
        assert_eq!(rec.summary()["post_ms"], 720u64);
        assert_eq!(rec.pre_levels.unwrap().0, 10);
        assert_eq!(rec.post_levels.unwrap().0, 9);
    }

    #[test]
    fn a_full_preroll_leaves_only_the_remaining_budget_for_post_audio() {
        let mut ring = TriggerRing::default();
        let t0 = Instant::now();
        // 1.92 s preroll (the R1 gateway's 24-block flush), then the hit.
        for i in 0..24 {
            ring.push(&block(500), RATE, t0 + ms(80 * i));
        }
        let (_id, _) = ring.begin("r1", "暂停播放", 9, 2_000, t0 + ms(1_920));
        let rec = ring
            .push(&block(900), RATE, t0 + ms(2_000))
            .expect("one block of post audio completes the 2 s budget");
        assert_eq!(rec.pcm.len(), 2 * RATE as usize);
        assert_eq!(rec.summary()["pre_ms"], 1_920u64);
        assert_eq!(rec.summary()["post_ms"], 80u64);
    }

    #[test]
    fn the_post_hit_window_closes_even_while_budget_remains() {
        let mut ring = TriggerRing::default();
        let t0 = Instant::now();
        let (id, _) = ring.begin("r1", "退下", 1, 3_000, t0);
        ring.set_outcome(json!({"kind": "reflex_retreat"}));
        ring.push(&block(300), RATE, t0 + ms(80));
        // The next block arrives after the 800 ms window: not part of it.
        let rec = ring
            .push(&block(300), RATE, t0 + ms(POST_HIT_WINDOW_MS + 80))
            .expect("sealed");
        assert_eq!(rec.pcm.len(), BLOCK, "only the in-window block");
        assert_eq!(rec.summary()["outcome"]["kind"], "reflex_retreat");
        assert_eq!(rec.id(), id);
    }

    #[test]
    fn audio_from_before_the_uplink_was_gated_is_not_evidence() {
        let mut ring = TriggerRing::default();
        let t0 = Instant::now();
        ring.push(&block(400), RATE, t0);
        // Minutes later a gateway sends a bare keyword fact with no preroll.
        let (_id, _) = ring.begin("r1", "下一首", 2, 4_000, t0 + ms(600_000));
        let rec = ring
            .seal_expired(t0 + ms(600_000 + POST_HIT_WINDOW_MS))
            .expect("sealed");
        assert!(rec.pcm.is_empty(), "stale audio must not pose as evidence");
        assert_eq!(rec.summary()["pre_ms"], 0u64);
        assert!(rec.summary()["pre_levels"].is_null());
    }

    #[test]
    fn a_second_hit_seals_the_first_and_a_rate_change_does_not_mix_audio() {
        let mut ring = TriggerRing::default();
        let t0 = Instant::now();
        ring.push(&block(100), 8_000, t0);
        let (first, _) = ring.begin("r1", "你好小瑞", 1, 1_000, t0 + ms(10));
        // The next block is 16 kHz: the stream changed. The rolling window
        // restarts empty and the open 8 kHz capture is sealed at once with
        // only same-rate audio in it.
        let sealed = ring
            .push(&block(200), RATE, t0 + ms(20))
            .expect("a rate change seals the open capture");
        assert_eq!(sealed.id(), first);
        assert_eq!(sealed.sample_rate, 8_000);
        assert_eq!(sealed.pcm, block(100), "only same-rate audio");
        let (second, _) = ring.begin("r1", "暂停播放", 2, 2_000, t0 + ms(30));
        assert_ne!(first, second);
        let rec = ring
            .seal_expired(t0 + ms(30 + POST_HIT_WINDOW_MS))
            .expect("sealed");
        assert_eq!(rec.sample_rate, RATE);
        assert_eq!(
            rec.pcm,
            block(200),
            "the 16 kHz block is the second hit's pre audio"
        );
    }
}
