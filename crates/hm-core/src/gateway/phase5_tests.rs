// SPDX-License-Identifier: AGPL-3.0-only

//! Frame-shape regression tests extracted from gateway/mod.rs (R1 blocker #2
//! line-budget recovery, 2026-12-05; content unchanged).

use super::*;

#[test]
fn real_wav_playback_streams_play_begin_chunk_end_and_never_whole_wav_play() {
    let hub = DeviceHub::new();
    let (tx, mut rx) = outbound::outbound_channel();
    hub.attach_test_outbound(1, tx);

    // Build a valid 16kHz mono WAV with 20,000 bytes of PCM (>1 chunk).
    let pcm = vec![0x2Au8; 20_000];
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&((36 + pcm.len()) as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&32000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    wav.extend_from_slice(&pcm);

    let _ticket = hub
        .play(PlayRequest {
            device: "dot2-d".into(),
            content_ref: "tts:test".into(),
            audio_meta: AudioMeta {
                format: "wav".into(),
                sample_rate: 16000,
                channels: 1,
            },
            audio: Some(wav),
            channel: "voice".into(),
            text: Some("测试".into()),
            simulated_ms: None,
        })
        .unwrap();

    let mut frames = Vec::new();
    while let Ok(f) = rx.try_recv() {
        frames.push(f);
    }
    assert!(
        !frames.iter().any(|f| matches!(
            f,
            CoreFrame::Play {
                audio_b64: Some(_),
                ..
            }
        )),
        "whole-WAV CoreFrame::Play must never be emitted: {frames:?}"
    );
    assert!(matches!(frames.first(), Some(CoreFrame::PlayBegin { .. })));
    assert!(matches!(frames.last(), Some(CoreFrame::PlayEnd { .. })));
    let chunk_count = frames
        .iter()
        .filter(|f| matches!(f, CoreFrame::PlayChunk { .. }))
        .count();
    assert!(
        chunk_count >= 2,
        "expected multiple PlayChunk frames, got {chunk_count}"
    );
}

#[test]
fn led_config_frame_serializes_and_sends_via_hub() {
    let hub = DeviceHub::new();
    let (tx, mut rx) = outbound::outbound_channel();
    hub.attach_test_outbound(1, tx);

    hub.send_led_config("dot2-d", true, 1320, 420, 25, 3, true)
        .unwrap();
    let frame = rx.try_recv().unwrap();
    match &frame {
        CoreFrame::LedConfig {
            device,
            night_enabled,
            night_start_minute,
            night_end_minute,
            night_brightness_pct,
            orientation_rotation,
            orientation_reverse,
        } => {
            assert_eq!(device, "dot2-d");
            assert!(*night_enabled);
            assert_eq!(*night_start_minute, 1320);
            assert_eq!(*night_end_minute, 420);
            assert_eq!(*night_brightness_pct, 25);
            assert_eq!(*orientation_rotation, 3);
            assert!(*orientation_reverse);
        }
        other => panic!("expected LedConfig, got {other:?}"),
    }
    let wire = serde_json::to_value(&frame).unwrap();
    assert_eq!(wire["type"], "led_config");
    assert_eq!(wire["device"], "dot2-d");
    assert_eq!(wire["night_brightness_pct"], 25);
    assert_eq!(wire["orientation_rotation"], 3);
}
