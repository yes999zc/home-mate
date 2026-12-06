//! C3 interaction batch (2026-12): the media-period wake slice and the
//! wake-unheard feedback. Split out of `pump.rs` (the line gate) — everything
//! here is ticker-time bookkeeping; the wake-time arming lives in
//! `reflex.rs`, the takeover pause marker in the music runtime.
//!
//! - `media_wake_slice_sweep`: expire the bounded interaction slice a
//!   media-period wake opened (per-device `media_wake_slice` switch ON). The
//!   media itself never paused — it ducks on the gateway — so expiry just
//!   closes the session; nothing to resume, no farewell.
//! - `on_follow_windows_closed`: the bookkeeping of a CLEAN timeout close.
//!   `wake_unheard` records a keyword window that closed with no ASR segment
//!   (the R1 "total silence" incident, 2026-12-04) and answers ONE short
//!   local cue; the clean close also auto-resumes the media a WAKE paused —
//!   only a takeover pause answers (an explicit 暂停播放 keeps the person's
//!   hold; a stop or retreat discarded the session whole, owner rule).

use super::*;

/// C3: expire the bounded interaction slice a media-period wake opened
/// (per-device `media_wake_slice` switch). When the deadline passes with
/// no live input, task, or non-media output, the session closes quietly —
/// the media never paused, so there is nothing to resume and no farewell;
/// the ducking lifts on the gateway when its overlap window ends.
pub(super) fn media_wake_slice_sweep(pipe: &Arc<VoicePipeline>, now: u64) {
    let due: Vec<String> = {
        let states = crate::lock_or_recover(&pipe.states, "voice.states");
        states
            .iter()
            .filter(|(_, st)| st.media_slice_until_ms.is_some_and(|until| now >= until))
            .map(|(device, _)| device.clone())
            .collect()
    };
    for device in due {
        // Check the deadline, the idle facts, and close the session in ONE
        // critical section: a transcript arriving mid-sweep either lands
        // before (session busy → timer retired only) or after (its own
        // activation makes this close refuse on the generation).
        let outcome = {
            let mut states = crate::lock_or_recover(&pipe.states, "voice.states");
            let Some(st) = states.get_mut(&device) else {
                continue;
            };
            if !st.media_slice_until_ms.is_some_and(|until| now >= until) {
                continue; // a newer slice took over
            }
            st.media_slice_until_ms = None;
            let non_media_live = |o: &OutputRecord| o.channel != "media" && stage_is_live(&o.stage);
            // NOTE: deliberately NOT `session_open()` — past the follow
            // window it already reads false, while the session STATE is
            // still Listening exactly because the ordinary timeout close
            // is media-blocked. Closing that state is the slice's job.
            if st.participation.session.state != SessionState::Listening
                || st.input.is_some()
                || st.current_task.is_some()
                || st.participation.request_running()
                || st.outputs.values().any(non_media_live)
            {
                continue; // busy or already closed: the ordinary machinery owns the close
            }
            let closed = st.participation.close(
                st.participation.identity(),
                crate::voice::participation::CloseReason::Timeout,
                now,
            );
            if closed {
                st.follow_open_last_tick = false;
                st.follow_close_pending_at = None;
                st.window_opener = None;
                st.wake_unheard_armed = None;
                st.answer_expected_since_ms = None;
                st.last_wake = None;
            }
            closed
        };
        if outcome {
            pipe.note(
                "media_wake_slice_closed",
                json!({ "device": device, "after_ms": MEDIA_WAKE_SLICE_MS }),
            );
            pipe.release_sovereignty(&device, now, false);
            pipe.push_assistant_state(&device, false);
        }
    }
}

/// The per-window bookkeeping of a clean timeout close (called from the
/// follow-window sweep with the closing edges).
pub(super) fn on_follow_windows_closed(
    pipe: &Arc<VoicePipeline>,
    edges: &[(String, Option<usize>, bool)],
) {
    // C3 (wake_unheard): a keyword opened this window, nothing was ever
    // heard in it, and it closed — record the fact (the exportable
    // journal carries it to /voice/events) and answer ONE short local
    // cue, configurable off, instead of leaving the window silent.
    for (device, _, wake_unheard) in edges {
        if !wake_unheard {
            continue;
        }
        let cue_on = crate::lock_or_recover(&pipe.settings, "voice.settings")
            .effective_for(device)
            .wake_unheard_cue;
        pipe.note(
            "wake_unheard",
            json!({ "device": device, "reason": "keyword_window_closed_without_asr_segment",
                    "cue": cue_on }),
        );
        if cue_on {
            let phrase = crate::lock_or_recover(&pipe.settings, "voice.settings")
                .effective_for(device)
                .wake_unheard_ack;
            let pipe = pipe.clone();
            let d = device.clone();
            tokio::spawn(async move {
                if pipe
                    .play_local_ack_async(&d, &phrase, "wake_unheard_cue")
                    .await
                    .is_none()
                {
                    pipe.note(
                        "wake_unheard_cue_skipped",
                        json!({ "device": d, "why": "no ready local wav, muted, or no permit" }),
                    );
                }
            });
        }
    }
    // C3: a CLEAN session end (timeout close, not a retreat or an explicit
    // stop — both of those discard or mark the session so it can never get
    // here) resumes the media a wake paused. Only a takeover pause answers:
    // an explicit 暂停播放 keeps the person's hold (owner rule 2026-12).
    for (device, _, _) in edges {
        let (muted, busy) = {
            let states = crate::lock_or_recover(&pipe.states, "voice.states");
            let Some(st) = states.get(device) else {
                continue;
            };
            (
                st.muted == Some(true),
                st.current_task.is_some()
                    || st
                        .outputs
                        .values()
                        .any(|o| o.channel != "media" && stage_is_live(&o.stage)),
            )
        };
        if muted || busy {
            continue;
        }
        let Some(music) = pipe.music() else {
            continue;
        };
        let m = music.clone();
        let d = device.clone();
        tokio::spawn(async move {
            m.auto_resume_takeover_paused(&d, "follow_window_closed")
                .await;
        });
    }
}
