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
