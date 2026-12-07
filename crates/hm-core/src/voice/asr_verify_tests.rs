//! The mid-segment suspect-drop ASR verify (PR #352, field case LX06 17:49:34).
//! Lives in its own module because `v2_tests.rs` sits at the 3000-line gate.
use super::*;

/// The handler requires a known device (the identity gate reads its state).
/// Local copy of the `v2_tests` helper — that module is at the line gate.
fn ensure_device(p: &Arc<VoicePipeline>, device: &str) {
    p.states
        .lock()
        .unwrap()
        .entry(device.to_string())
        .or_default();
}

#[tokio::test]
async fn mid_segment_drop_arms_asr_verify_without_opening_session() {
    struct VerifyAsr;
    #[async_trait::async_trait]
    impl crate::speech::AsrClient for VerifyAsr {
        async fn transcribe(&self, _wav: &[u8]) -> Result<String, crate::speech::SpeechError> {
            Ok("你好小智今天天气".into())
        }
        fn provider(&self) -> &str {
            "verify-asr"
        }
    }
    let store = Arc::new(Store::open_in_memory().unwrap());
    let pipe = VoicePipeline::new(
        DeviceHub::new(),
        store.clone(),
        Arc::new(TaskRegistry::new(store)),
        Arc::new(|| Err("no agent".into())),
        Arc::new(|| Err("no tts".into())),
        Arc::new(|| Ok(Arc::new(VerifyAsr))),
        std::env::temp_dir().join(id::next("hm-midseg")),
    );
    {
        let mut s = pipe.settings.lock().unwrap();
        s.proactive_asr_wake = false;
        s.wake_words = vec!["你好小智".into()];
    }
    let mut mic_rx = pipe.mic_rx.lock().unwrap().take().unwrap();
    let (dev, now, loud, quiet) = (
        "lx06",
        id::now_ms(),
        vec![10_000i16; 1280],
        vec![0i16; 1280],
    );
    ensure_device(&pipe, dev);
    for i in 0..30u64 {
        pipe.feed_chunk(
            dev.into(),
            loud.clone(),
            16_000,
            1,
            now + i * 80,
            Default::default(),
        );
    }
    pipe.on_keyword_at(
        dev,
        "你好小智",
        now + 2400,
        Some(2400),
        false,
        Default::default(),
        Some(-20.0),
        Some(40),
        WakeAcoustics {
            tier: Some("real".into()),
            wake_dur_ms: Some(720),
            max_gap_ms: Some(120),
            l2_passed: Some(true),
            wake_end_cursor: None,
            class: None,
        },
        false,
    );
    assert_eq!(
        pipe.states.lock().unwrap()[dev].participation.session.state,
        SessionState::Idle
    );
    assert_eq!(
        pipe.states.lock().unwrap()[dev]
            .input
            .as_ref()
            .map(|i| i.eligibility),
        Some("asr_verify")
    );
    for i in 30..42u64 {
        pipe.feed_chunk(
            dev.into(),
            quiet.clone(),
            16_000,
            1,
            now + i * 80,
            Default::default(),
        );
    }
    let msg = tokio::time::timeout(std::time::Duration::from_secs(2), mic_rx.recv())
        .await
        .unwrap()
        .unwrap();
    pipe.handle_mic_transcript(msg).await;
    assert_eq!(
        pipe.states.lock().unwrap()[dev].participation.session.state,
        SessionState::Listening
    );
}

#[tokio::test]
async fn mid_segment_asr_verify_uses_real_kws_timestamp_to_suppress_long_utterance_double_response()
{
    struct LongUtteranceAsr;
    #[async_trait::async_trait]
    impl crate::speech::AsrClient for LongUtteranceAsr {
        async fn transcribe(&self, _wav: &[u8]) -> Result<String, crate::speech::SpeechError> {
            // Simulate a slow ASR round-trip after a long sentence.
            Ok("你好小智帮我查一下明天上午九点半的天气预报".into())
        }
        fn provider(&self) -> &str {
            "long-utterance-asr"
        }
    }

    let store = Arc::new(Store::open_in_memory().unwrap());
    let pipe = VoicePipeline::new(
        DeviceHub::new(),
        store.clone(),
        Arc::new(TaskRegistry::new(store)),
        Arc::new(|| Err("no agent".into())),
        Arc::new(|| Err("no tts".into())),
        Arc::new(|| Ok(Arc::new(LongUtteranceAsr))),
        std::env::temp_dir().join(id::next("hm-arb-long")),
    );
    {
        let mut s = pipe.settings.lock().unwrap();
        s.proactive_asr_wake = false;
        s.wake_words = vec!["你好小智".into()];
        s.wake_arbitration = WakeArbitration::Enforce;
    }

    let mut mic_rx = pipe.mic_rx.lock().unwrap().take().unwrap();
    let dev = "r1-study";
    ensure_device(&pipe, dev);

    // Anchor T0 ~6.5 s in the past to reproduce a 5.5 s utterance + 1.0 s ASR
    // round-trip (well beyond old 4.8 s RECENT_FOREIGN_TTL_MS and COALESCE_MS=2.4 s,
    // yet well inside the new 12 s RECENT_FOREIGN_TTL_MS sliding window).
    let now = id::now_ms();
    let t0_ms = now.saturating_sub(6_500);

    // Peer `dot2-d` heard the same wake word at T0 with stronger RMS (-14 dBFS)
    // and broadcast its claim into our arbiter's recent_foreign sliding window.
    let peer_claim = crate::arbitration::Claim::new("dot2-d", t0_ms as i64, Some(-14.0))
        .with_calibrated(true)
        .with_word("你好小智");
    pipe.arbiter.inbound(peer_claim);

    // `r1-study` opens a speech segment and receives a real KWS hit at T0 + 180 ms
    // with weaker RMS (-24 dBFS) that `mid_segment_wake_trigger` diverts to `asr_verify`.
    let loud = vec![10_000i16; 1280];
    let quiet = vec![0i16; 1280];
    for i in 0..30u64 {
        pipe.feed_chunk(
            dev.into(),
            loud.clone(),
            16_000,
            1,
            t0_ms + i * 80,
            Default::default(),
        );
    }
    let kws_ts = t0_ms + 220;
    let kws_lag = 40;
    pipe.on_keyword_at(
        dev,
        "你好小智",
        kws_ts,
        Some(2400),
        false,
        Default::default(),
        Some(-24.0),
        Some(kws_lag),
        WakeAcoustics {
            tier: Some("real".into()),
            wake_dur_ms: Some(720),
            max_gap_ms: Some(120),
            l2_passed: Some(true),
            wake_end_cursor: None,
            class: None,
        },
        false,
    );

    // Confirm `InputLease` recorded the true KWS `(heard_ms, rms_dbfs)`.
    {
        let st = &pipe.states.lock().unwrap()[dev];
        let lease = st.input.as_ref().expect("input lease present");
        assert_eq!(lease.eligibility, "asr_verify");
        assert_eq!(
            lease.kws_verify_claim,
            Some(((kws_ts - kws_lag) as i64, Some(-24.0)))
        );
    }

    // Close the VAD segment so ASR runs at wall-clock `now` (~6.5 s after T0).
    for i in 30..42u64 {
        pipe.feed_chunk(
            dev.into(),
            quiet.clone(),
            16_000,
            1,
            t0_ms + i * 80,
            Default::default(),
        );
    }
    let msg = tokio::time::timeout(std::time::Duration::from_secs(2), mic_rx.recv())
        .await
        .unwrap()
        .unwrap();
    pipe.handle_mic_transcript(msg).await;

    // Because `admit_asr_wake_with_hint` anchored on `t0_ms + 180` (within 2400 ms
    // of `dot2-d`'s `t0_ms`) instead of `id::now_ms()` (+6500 ms), `r1-study` loses
    // to `dot2-d` and MUST stay Idle (zero double response).
    assert_eq!(
        pipe.states.lock().unwrap()[dev].participation.session.state,
        SessionState::Idle,
        "r1-study must suppress double response when dot2-d won the same utterance ~6.5 s earlier"
    );

    // Verify a genuinely new utterance 5 s later (`|5000 ms| > COALESCE_MS = 2400 ms`)
    // is NOT falsely blocked by the 12 s retention TTL.
    pipe.states
        .lock()
        .unwrap()
        .get_mut(dev)
        .unwrap()
        .last_reflex = None;
    pipe.last_arbitration.lock().unwrap().remove(dev);
    let later_wake_ms = (t0_ms + 5_000) as i64;
    assert!(
        pipe.admit_asr_wake_with_hint(
            dev,
            "你好小智",
            "你好小智几点了",
            Some(input::AsrWakeClaimHint::Kws {
                heard_ms: later_wake_ms,
                rms_dbfs: Some(-20.0),
            }),
        )
        .await,
        "a distinct utterance > COALESCE_MS (2400 ms) later must still be admitted"
    );
}
