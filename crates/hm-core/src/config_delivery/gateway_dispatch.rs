//! Gateway v2 (`config_apply_v2`) preflight, dispatch, receipt awaiting,
//! and rollback compensation for `ConfigApplyCoordinator`.

use super::{digest, DeliveryError, Result};
use crate::config::{
    compile_keywords, reflex_intent_map, reflex_intent_pairs, reflex_tokens, AudioEqConfig,
    DeviceLedConfig, ReflexConfig, ReflexIntent, ReflexWord, UnitAcousticProfile,
};
use crate::gateway::{
    ConfigApplyRequest, ConfigBlock, ConfigReceiptStatus, ConfigValidateRequest, DeviceHub,
    GatewayFrame,
};
use crate::id;
use serde_json::{json, Value};
use std::time::Duration;

const DEFAULT_PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_APPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// Real `hm-kws` sidecar cold reload takes ~6.8s on Dot2 and ~11.8s on LX06
/// (+ up to 1.5s kill grace), and the Linux Gateway enforces a 20s reload
/// deadline (`KWS_RELOAD_TIMEOUT_MS`). Keep Core's `ConfigBlock::Kws` wait
/// strictly above Gateway's timeout so Gateway reports deterministic
/// `Failed(kws_reload_timeout)` rather than Core spuriously timing out first.
const KWS_APPLY_TIMEOUT: Duration = Duration::from_secs(25);

pub(super) fn apply_timeout_for(block: ConfigBlock) -> Duration {
    match block {
        ConfigBlock::Kws => KWS_APPLY_TIMEOUT,
        _ => DEFAULT_APPLY_TIMEOUT,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct GatewayDispatchOutcome {
    pub(crate) state: &'static str,
    pub(crate) error: Option<String>,
    pub(crate) receipt: Value,
}

fn merge_wake_phrases_into_reflex(
    base: Option<&ReflexConfig>,
    phrases: &[String],
    err_path: &str,
) -> Result<ReflexConfig> {
    let mut rfx = base.cloned().unwrap_or_default();
    let cleaned: Vec<String> = phrases
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        return Ok(rfx);
    }
    let mut next_words = Vec::with_capacity(cleaned.len() + rfx.words.len());
    for phrase in &cleaned {
        if let Some(existing) = rfx.words.iter().find(|w| w.text.trim() == phrase) {
            let tokens = if existing.tokens.trim().is_empty() {
                reflex_tokens(phrase)
                    .map_err(|e| DeliveryError::new("INVALID_REFLEX", e).at(err_path))?
            } else {
                existing.tokens.clone()
            };
            next_words.push(ReflexWord {
                text: phrase.clone(),
                tokens,
                intent: ReflexIntent::Wake,
                enabled: true,
            });
        } else {
            let tokens = reflex_tokens(phrase)
                .map_err(|e| DeliveryError::new("INVALID_REFLEX", e).at(err_path))?;
            next_words.push(ReflexWord {
                text: phrase.clone(),
                tokens,
                intent: ReflexIntent::Wake,
                enabled: true,
            });
        }
    }
    for word in rfx.words {
        if word.intent != ReflexIntent::Wake && !cleaned.iter().any(|p| p == word.text.trim()) {
            next_words.push(word);
        }
    }
    rfx.words = next_words;
    Ok(rfx)
}

fn merge_retreat_words_into_reflex(
    base: Option<&ReflexConfig>,
    words: &[String],
    err_path: &str,
) -> Result<ReflexConfig> {
    let mut rfx = base.cloned().unwrap_or_default();
    let cleaned: Vec<String> = words
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        return Ok(rfx);
    }
    let mut next_words = Vec::with_capacity(cleaned.len() + rfx.words.len());
    for word in rfx.words.iter() {
        if word.intent != ReflexIntent::Retreat && !cleaned.iter().any(|p| p == word.text.trim()) {
            next_words.push(word.clone());
        }
    }
    for phrase in &cleaned {
        if let Some(existing) = rfx.words.iter().find(|w| w.text.trim() == phrase) {
            let tokens = if existing.tokens.trim().is_empty() {
                reflex_tokens(phrase)
                    .map_err(|e| DeliveryError::new("INVALID_REFLEX", e).at(err_path))?
            } else {
                existing.tokens.clone()
            };
            next_words.push(ReflexWord {
                text: phrase.clone(),
                tokens,
                intent: ReflexIntent::Retreat,
                enabled: true,
            });
        } else {
            let tokens = reflex_tokens(phrase)
                .map_err(|e| DeliveryError::new("INVALID_REFLEX", e).at(err_path))?;
            next_words.push(ReflexWord {
                text: phrase.clone(),
                tokens,
                intent: ReflexIntent::Retreat,
                enabled: true,
            });
        }
    }
    rfx.words = next_words;
    Ok(rfx)
}

fn compile_kws_block(
    rfx: &ReflexConfig,
    threshold: Option<f64>,
    score: Option<f64>,
    err_path: &str,
) -> Result<Value> {
    let keywords =
        compile_keywords(rfx).map_err(|e| DeliveryError::new("INVALID_REFLEX", e).at(err_path))?;
    let (retreat_words, intents_hash) = reflex_intent_map(rfx);
    // Contract v0.33: the map rides the block, but only as far as a gateway
    // that declared `kws_intents` — `kws_values_for` strips it for the rest.
    let mut kws = json!({
        "keywords": keywords,
        "retreat_words": retreat_words,
        "intents_hash": intents_hash,
        "intents": reflex_intent_pairs(rfx),
    });
    if let Some(t) = threshold {
        kws["threshold"] = json!(t);
    }
    if let Some(s) = score {
        kws["score"] = json!(s);
    }
    Ok(kws)
}

/// The KWS block values a given device may receive. The Linux gateway
/// validates this block with `deny_unknown_fields`, so a gateway that did not
/// declare `KWS_INTENTS_CAPABILITY` must get the values it has always had —
/// byte for byte, which also keeps its block hash (and therefore its loaded
/// vocabulary) unmoved when this core is upgraded.
pub(crate) fn kws_values_for(hub: &DeviceHub, device: &str, mut values: Value) -> Value {
    if !hub.device_supports(device, crate::gateway::KWS_INTENTS_CAPABILITY) {
        if let Some(obj) = values.as_object_mut() {
            obj.remove("intents");
        }
    }
    values
}

fn build_led_payload(led: &DeviceLedConfig, timezone: &str) -> Value {
    let tz = if timezone.trim().is_empty() {
        "Asia/Shanghai"
    } else {
        timezone.trim()
    };
    json!({
        "night_enabled": led.night_enabled,
        "night_start_minute": led.night_start_minute,
        "night_end_minute": led.night_end_minute,
        "night_brightness_pct": led.night_brightness_pct,
        "orientation_rotation": led.orientation_rotation,
        "orientation_reverse": led.orientation_reverse,
        "timezone": tz,
    })
}

/// Resolve the effective `onset_threshold_dbfs` for `device`: the profile's
/// calibrated value, else the node's effective `vad.start_db`, else -40.0.
pub(super) fn resolved_onset_db(
    prof: &UnitAcousticProfile,
    current_voice: Option<&crate::voice::VoiceSettings>,
    device: &str,
) -> f32 {
    prof.onset_threshold_dbfs
        .unwrap_or_else(|| {
            current_voice
                .and_then(|v| {
                    v.vad_by_device
                        .get(device)
                        .or(v.vad.as_ref())
                        .map(|vad| vad.start_db)
                })
                .unwrap_or(-40.0)
        })
        .clamp(-120.0, 0.0)
}

/// Resolve the delivered `media_duck_db` (`P1-1`): an explicit profile value
/// wins; otherwise a device whose effective `media_wake_slice` switch is ON
/// gets the -12.0 dB slice default; `None` omits the key entirely so the
/// gateway keeps its persisted depth instead of overwriting it with null.
pub(super) fn resolved_media_duck_db(
    prof: &UnitAcousticProfile,
    current_voice: Option<&crate::voice::VoiceSettings>,
    device: &str,
) -> Option<f32> {
    prof.media_duck_db.or_else(|| {
        current_voice
            .is_some_and(|v| v.effective_for(device).media_wake_slice)
            .then_some(-12.0)
    })
}

/// Assemble the contract-exact `ConfigBlock::Acoustics` values. `media_duck_db`
/// is included ONLY when resolved, matching `SavedAcoustics` serialization.
pub(super) fn acoustics_block_values(
    prof: &UnitAcousticProfile,
    onset_threshold_dbfs: f32,
    media_duck_db: Option<f32>,
) -> Value {
    let mut values = json!({
        "volume_cap": prof.volume_cap,
        "mix_gain": prof.mix_gain,
        "onset_threshold_dbfs": onset_threshold_dbfs,
        "mic_gain_offset_db": prof.mic_gain_offset_db,
    });
    if let Some(db) = media_duck_db {
        values["media_duck_db"] = json!(db);
    }
    values
}

/// Effective per-device `media_wake_slice` switch read straight from the
/// serialized `mode` delivery JSON (`device_overrides[device]` wins over the
/// node-level default; absent means OFF).
pub(super) fn mode_json_media_wake_slice(mode: Option<&Value>, device: &str) -> bool {
    mode.and_then(|m| m.get("device_overrides"))
        .and_then(|o| o.get(device))
        .and_then(|o| o.get("media_wake_slice"))
        .and_then(Value::as_bool)
        .or_else(|| {
            mode.and_then(|m| m.get("media_wake_slice"))
                .and_then(Value::as_bool)
        })
        .unwrap_or(false)
}

/// Build the Gateway `ConfigBlock` and its contract-exact `values` JSON for
/// a given `ConfigDelivery` block.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_gateway_payload(
    block_name: &str,
    device: &str,
    kws_class: crate::voice::DeviceKwsClass,
    desired: &Value,
    expected: Option<&Value>,
    current_voice: Option<&crate::voice::VoiceSettings>,
    current_reflex: Option<&ReflexConfig>,
    current_node: Option<&Value>,
    current_led: Option<&DeviceLedConfig>,
    current_acoustic: Option<&UnitAcousticProfile>,
) -> Result<Vec<(ConfigBlock, Value)>> {
    build_gateway_payload_with_kws_defaults(
        block_name,
        device,
        kws_class,
        (None, None),
        desired,
        expected,
        current_voice,
        current_reflex,
        current_node,
        current_led,
        current_acoustic,
    )
}

/// Same as [`build_gateway_payload`] with optional hardware-calibrated KWS
/// defaults self-declared by the gateway in `HelloDevice` (`P2-4`).
#[allow(clippy::too_many_arguments)]
pub(super) fn build_gateway_payload_with_kws_defaults(
    block_name: &str,
    device: &str,
    kws_class: crate::voice::DeviceKwsClass,
    hello_kws_defaults: (Option<f64>, Option<f64>),
    desired: &Value,
    expected: Option<&Value>,
    current_voice: Option<&crate::voice::VoiceSettings>,
    current_reflex: Option<&ReflexConfig>,
    current_node: Option<&Value>,
    current_led: Option<&DeviceLedConfig>,
    current_acoustic: Option<&UnitAcousticProfile>,
) -> Result<Vec<(ConfigBlock, Value)>> {
    let mut out = Vec::new();
    match block_name {
        "audio_eq" => {
            let eq: AudioEqConfig = serde_json::from_value(desired.clone())?;
            eq.validate()
                .map_err(|e| DeliveryError::new("INVALID_AUDIO_EQ", e).at("audio_eq"))?;
            let bands: Vec<Value> = eq
                .bands
                .iter()
                .map(|b| json!({ "freq": b.freq, "gain_db": b.gain_db, "q": b.q }))
                .collect();
            out.push((
                ConfigBlock::AudioEq,
                json!({ "curve": eq.curve, "bands": bands }),
            ));
        }
        "device_led_configs" => {
            let entry = desired.get(device).cloned().unwrap_or_else(|| json!({}));
            let led: DeviceLedConfig = serde_json::from_value(entry)?;
            led.validate().map_err(|e| {
                DeliveryError::new("INVALID_LED_CONFIG", e.to_string()).at("device_led_configs")
            })?;
            let tz = current_node
                .and_then(|n| n.get("led"))
                .and_then(|l| l.get("timezone"))
                .and_then(Value::as_str)
                .unwrap_or("Asia/Shanghai");
            out.push((ConfigBlock::Led, build_led_payload(&led, tz)));
        }
        "unit_acoustic_profiles" => {
            let entry = desired.get(device).cloned().unwrap_or_else(|| json!({}));
            let prof: UnitAcousticProfile = serde_json::from_value(entry)?;
            prof.validate().map_err(|e| {
                DeliveryError::new("INVALID_ACOUSTIC_PROFILE", e.to_string())
                    .at("unit_acoustic_profiles")
            })?;
            if prof.mix_gain > 2.0 {
                return Err(DeliveryError::new(
                    "INVALID_ACOUSTIC_PROFILE",
                    format!("mix_gain {} exceeds Gateway max 2.0", prof.mix_gain),
                ));
            }
            let onset_threshold_dbfs = resolved_onset_db(&prof, current_voice, device);
            let media_duck_db = resolved_media_duck_db(&prof, current_voice, device);
            out.push((
                ConfigBlock::Acoustics,
                acoustics_block_values(&prof, onset_threshold_dbfs, media_duck_db),
            ));
        }
        "reflex" => {
            let mut rfx: ReflexConfig = serde_json::from_value(desired.clone())?;
            let dev_ov = current_voice.and_then(|v| v.device_overrides.get(device));
            if let Some(ov_wakes) = dev_ov.and_then(|o| o.wake_words.as_ref()) {
                rfx = merge_wake_phrases_into_reflex(Some(&rfx), ov_wakes, "reflex")?;
            }
            if let Some(ov_retreat) = dev_ov.and_then(|o| o.retreat_words.as_ref()) {
                rfx = merge_retreat_words_into_reflex(Some(&rfx), ov_retreat, "reflex")?;
            }
            let (kws_t, kws_s) = match current_voice {
                Some(v) => {
                    let (t, s) =
                        v.effective_kws_for_with_defaults(device, kws_class, hello_kws_defaults);
                    (Some(t), Some(s))
                }
                None => match kws_class {
                    crate::voice::DeviceKwsClass::Android => (
                        hello_kws_defaults
                            .0
                            .or_else(|| Some(crate::voice::default_android_kws_threshold())),
                        hello_kws_defaults
                            .1
                            .or_else(|| Some(crate::voice::default_android_kws_score())),
                    ),
                    crate::voice::DeviceKwsClass::Lx06 => (
                        hello_kws_defaults
                            .0
                            .or_else(|| Some(crate::voice::default_lx06_kws_threshold())),
                        hello_kws_defaults
                            .1
                            .or_else(|| Some(crate::voice::default_lx06_kws_score())),
                    ),
                    crate::voice::DeviceKwsClass::Standard => hello_kws_defaults,
                },
            };
            let kws = compile_kws_block(&rfx, kws_t, kws_s, "reflex")?;
            out.push((ConfigBlock::Kws, kws));
        }
        "node" => {
            let prev_led = expected.and_then(|e| e.get("led"));
            let prev_wake = expected.and_then(|e| e.get("wake"));
            let wake_changed = desired.get("wake") != prev_wake;
            let led_changed = desired.get("led") != prev_led;
            if led_changed || !wake_changed {
                if let Some(tz) = desired
                    .get("led")
                    .and_then(|l| l.get("timezone"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    let led = current_led.cloned().unwrap_or_default();
                    out.push((ConfigBlock::Led, build_led_payload(&led, tz)));
                }
            }
            if wake_changed {
                if let Some(phrases_arr) = desired
                    .get("wake")
                    .and_then(|w| w.get("phrases"))
                    .and_then(Value::as_array)
                {
                    let dev_ov = current_voice.and_then(|v| v.device_overrides.get(device));
                    let phrases: Vec<String> =
                        if let Some(ov_wakes) = dev_ov.and_then(|o| o.wake_words.as_ref()) {
                            ov_wakes.clone()
                        } else {
                            phrases_arr
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        };
                    let mut rfx = merge_wake_phrases_into_reflex(
                        current_reflex,
                        &phrases,
                        "node.wake.phrases",
                    )?;
                    if let Some(ov_retreat) = dev_ov.and_then(|o| o.retreat_words.as_ref()) {
                        rfx = merge_retreat_words_into_reflex(
                            Some(&rfx),
                            ov_retreat,
                            "node.wake.phrases",
                        )?;
                    }
                    let (kws_t, kws_s) = match current_voice {
                        Some(v) => {
                            let (t, s) = v.effective_kws_for_with_defaults(
                                device,
                                kws_class,
                                hello_kws_defaults,
                            );
                            (Some(t), Some(s))
                        }
                        None => match kws_class {
                            crate::voice::DeviceKwsClass::Android => (
                                hello_kws_defaults.0.or_else(|| {
                                    Some(crate::voice::default_android_kws_threshold())
                                }),
                                hello_kws_defaults
                                    .1
                                    .or_else(|| Some(crate::voice::default_android_kws_score())),
                            ),
                            crate::voice::DeviceKwsClass::Lx06 => (
                                hello_kws_defaults
                                    .0
                                    .or_else(|| Some(crate::voice::default_lx06_kws_threshold())),
                                hello_kws_defaults
                                    .1
                                    .or_else(|| Some(crate::voice::default_lx06_kws_score())),
                            ),
                            crate::voice::DeviceKwsClass::Standard => hello_kws_defaults,
                        },
                    };
                    let kws = compile_kws_block(&rfx, kws_t, kws_s, "node.wake.phrases")?;
                    out.push((ConfigBlock::Kws, kws));
                }
            }
        }
        "mode" => {
            // Per-device `duplex_requested` diff (`MG-P1-02`): only dispatch
            // `ConfigBlock::Duplex` to a device whose own requested mode changed.
            let prev_dev_duplex = expected
                .and_then(|e| e.get("duplex_requested"))
                .and_then(|m| m.get(device))
                .and_then(Value::as_str);
            let next_dev_duplex = desired
                .get("duplex_requested")
                .and_then(|m| m.get(device))
                .and_then(Value::as_str);
            if next_dev_duplex != prev_dev_duplex {
                if let Some(req) = next_dev_duplex {
                    out.push((ConfigBlock::Duplex, json!({ "duplex_requested": req })));
                } else if expected.is_some() {
                    out.push((ConfigBlock::Duplex, json!({ "duplex_requested": "half" })));
                }
            }
            let prev_kws_t = expected.and_then(|e| e.get("kws_threshold"));
            let prev_kws_s = expected.and_then(|e| e.get("kws_score"));
            let prev_wake = expected.and_then(|e| e.get("wake_words"));
            let prev_retreat = expected.and_then(|e| e.get("retreat_words"));
            if desired.get("kws_threshold") != prev_kws_t
                || desired.get("kws_score") != prev_kws_s
                || desired.get("wake_words") != prev_wake
                || desired.get("retreat_words") != prev_retreat
            {
                let dev_ov = current_voice.and_then(|v| v.device_overrides.get(device));
                let eff_voice = current_voice.map(|v| v.effective_for(device));
                // Prefer per-device `device_overrides[device]` over global desired
                // values so global config_delivery pushes never clobber per-device overrides.
                let mut wake_words: Vec<String> =
                    if let Some(ov_wakes) = dev_ov.and_then(|o| o.wake_words.as_ref()) {
                        ov_wakes.clone()
                    } else if desired.get("wake_words") != prev_wake {
                        desired
                            .get("wake_words")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                if wake_words.is_empty() {
                    if let Some(node_phrases) = current_node
                        .and_then(|n| n.get("wake"))
                        .and_then(|w| w.get("phrases"))
                        .and_then(Value::as_array)
                    {
                        wake_words = node_phrases
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect();
                    }
                }
                let mut rfx =
                    merge_wake_phrases_into_reflex(current_reflex, &wake_words, "mode.wake_words")?;
                let retreat_words: Option<Vec<String>> =
                    if let Some(ov_retreat) = dev_ov.and_then(|o| o.retreat_words.as_ref()) {
                        Some(ov_retreat.clone())
                    } else if desired.get("retreat_words") != prev_retreat {
                        desired
                            .get("retreat_words")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_string)
                                    .collect()
                            })
                    } else {
                        None
                    };
                if let Some(rw) = retreat_words.as_deref() {
                    rfx = merge_retreat_words_into_reflex(Some(&rfx), rw, "mode.retreat_words")?;
                }
                let threshold = dev_ov
                    .and_then(|o| o.kws_threshold)
                    .or(hello_kws_defaults.0)
                    .or_else(|| match kws_class {
                        crate::voice::DeviceKwsClass::Android => {
                            Some(crate::voice::default_android_kws_threshold())
                        }
                        crate::voice::DeviceKwsClass::Lx06 => {
                            Some(crate::voice::default_lx06_kws_threshold())
                        }
                        crate::voice::DeviceKwsClass::Standard => desired
                            .get("kws_threshold")
                            .and_then(Value::as_f64)
                            .or_else(|| eff_voice.as_ref().map(|v| v.kws_threshold)),
                    });
                let score = dev_ov
                    .and_then(|o| o.kws_score)
                    .or(hello_kws_defaults.1)
                    .or_else(|| match kws_class {
                        crate::voice::DeviceKwsClass::Android => {
                            Some(crate::voice::default_android_kws_score())
                        }
                        crate::voice::DeviceKwsClass::Lx06 => {
                            Some(crate::voice::default_lx06_kws_score())
                        }
                        crate::voice::DeviceKwsClass::Standard => desired
                            .get("kws_score")
                            .and_then(Value::as_f64)
                            .or_else(|| eff_voice.as_ref().map(|v| v.kws_score)),
                    });
                let kws = compile_kws_block(&rfx, threshold, score, "mode")?;
                out.push((ConfigBlock::Kws, kws));
            }
            // P1-1: when a device's effective `media_wake_slice` switch
            // changes, the slice-default duck depth (-12.0 dB) moves in or
            // out of the Acoustics payload. Schedule ONE `ConfigBlock::Acoustics`
            // re-push from the SAVED per-unit profile so the default takes
            // effect immediately instead of waiting for the next acoustic
            // write. Requires an explicitly saved profile (measured per unit
            // and never invented) and no explicit `media_duck_db` (an explicit
            // depth never changes with the switch). Device capability is
            // checked per block by the dispatch loop.
            let prev_slice = mode_json_media_wake_slice(expected, device);
            let next_slice = mode_json_media_wake_slice(Some(desired), device);
            if expected.is_some() && prev_slice != next_slice {
                if let Some(prof) = current_acoustic {
                    if prof.media_duck_db.is_none() {
                        let onset = resolved_onset_db(prof, current_voice, device);
                        let duck = next_slice.then_some(-12.0);
                        out.push((
                            ConfigBlock::Acoustics,
                            acoustics_block_values(prof, onset, duck),
                        ));
                    }
                }
            }
        }
        _ => {}
    }
    Ok(out)
}

/// Dispatch one Gateway `ConfigBlock` with preflight (`ConfigStateGet` +
/// `ConfigValidate`), `ConfigApply`, receipt awaiting (`Persisted -> Active`),
/// and one automatic retry on `retryable == true`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn dispatch_block_v2(
    hub: &DeviceHub,
    device: &str,
    core_node_id: &str,
    data_epoch: u64,
    application_id: &str,
    desired_revision: u64,
    block_generation: u64,
    block: ConfigBlock,
    values: Value,
) -> GatewayDispatchOutcome {
    dispatch_block_v2_inner(
        hub,
        device,
        core_node_id,
        data_epoch,
        application_id,
        desired_revision,
        block_generation,
        block,
        values,
        false,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_block_v2_clamped(
    hub: &DeviceHub,
    device: &str,
    core_node_id: &str,
    data_epoch: u64,
    application_id: &str,
    desired_revision: u64,
    block_generation: u64,
    block: ConfigBlock,
    values: Value,
) -> GatewayDispatchOutcome {
    dispatch_block_v2_inner(
        hub,
        device,
        core_node_id,
        data_epoch,
        application_id,
        desired_revision,
        block_generation,
        block,
        values,
        true,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_block_v2_reconcile(
    hub: &DeviceHub,
    device: &str,
    core_node_id: &str,
    data_epoch: u64,
    application_id: &str,
    desired_revision: u64,
    block_generation: u64,
    block: ConfigBlock,
    values: Value,
) -> GatewayDispatchOutcome {
    dispatch_block_v2_inner(
        hub,
        device,
        core_node_id,
        data_epoch,
        application_id,
        desired_revision,
        block_generation,
        block,
        values,
        true,
        true,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_block_v2_inner(
    hub: &DeviceHub,
    device: &str,
    core_node_id: &str,
    data_epoch: u64,
    application_id: &str,
    desired_revision: u64,
    block_generation: u64,
    block: ConfigBlock,
    values: Value,
    clamp_generation: bool,
    skip_if_active_hash_matches: bool,
) -> GatewayDispatchOutcome {
    // The one place every v2 path hands a block to a gateway: shape the
    // values for THIS gateway before the hash is taken, so what is hashed is
    // exactly what the gateway will validate.
    let values = if block == ConfigBlock::Kws {
        kws_values_for(hub, device, values)
    } else {
        values
    };
    let block_hash = match digest(&values) {
        Ok(h) => h,
        Err(e) => {
            return GatewayDispatchOutcome {
                state: "failed",
                error: Some(format!("BLOCK_HASH_FAILED: {}", e.detail)),
                receipt: json!({ "block": block, "state": "failed", "reason": e.detail }),
            };
        }
    };

    for attempt in 0..2 {
        // 1. Preflight: ConfigStateGet to acquire boot_id + state_revision fencing.
        let (boot_id, state_rev, mut cap_fp, effective_gen) = match hub
            .config_state_get(device, DEFAULT_PREFLIGHT_TIMEOUT)
            .await
        {
            Ok(GatewayFrame::ConfigState {
                gateway_boot_id,
                state_revision,
                capability_fingerprint,
                blocks,
                ..
            }) => {
                if skip_if_active_hash_matches {
                    if let Some(matched) = blocks.iter().find(|b| {
                        b.block == block
                            && b.state == ConfigReceiptStatus::Active
                            && b.active_hash.as_deref() == Some(block_hash.as_str())
                    }) {
                        return GatewayDispatchOutcome {
                            state: "applied",
                            error: None,
                            receipt: json!({
                                "block": block,
                                "state": ConfigReceiptStatus::Active,
                                "skipped_unchanged": true,
                                "block_generation": matched.block_generation,
                                "gateway_boot_id": gateway_boot_id,
                                "state_revision": state_revision,
                                "persisted_hash": matched.persisted_hash,
                                "active_hash": matched.active_hash,
                                "active_values": matched.active_values,
                            }),
                        };
                    }
                }
                let effective_gen = if clamp_generation {
                    let existing = blocks
                        .iter()
                        .filter(|b| b.block == block && b.data_epoch == data_epoch)
                        .map(|b| b.block_generation)
                        .max()
                        .unwrap_or(0);
                    block_generation.max(existing)
                } else {
                    block_generation
                };
                (
                    gateway_boot_id,
                    state_revision,
                    capability_fingerprint,
                    effective_gen,
                )
            }
            Ok(other) => {
                return GatewayDispatchOutcome {
                    state: "failed",
                    error: Some("GATEWAY_STATE_GET_UNEXPECTED".into()),
                    receipt: json!({ "block": block, "state": "failed", "detail": format!("{other:?}") }),
                };
            }
            Err(e) => {
                return GatewayDispatchOutcome {
                    state: "failed",
                    error: Some(format!("GATEWAY_PREFLIGHT_FAILED: {e}")),
                    receipt: json!({ "block": block, "state": "failed", "reason": e }),
                };
            }
        };

        // 2. Preflight: ConfigValidate
        match hub
            .config_validate(
                ConfigValidateRequest {
                    device: device.to_string(),
                    expected_gateway_boot_id: boot_id.clone(),
                    expected_state_revision: state_rev,
                    block,
                    schema_version: 1,
                    block_hash: block_hash.clone(),
                    values: values.clone(),
                },
                DEFAULT_PREFLIGHT_TIMEOUT,
            )
            .await
        {
            Ok(GatewayFrame::ConfigValidated {
                ok,
                supported,
                blockers,
                state,
                reason,
                retryable,
                capability_fingerprint,
                evidence,
                ..
            }) => {
                if capability_fingerprint.is_some() {
                    cap_fp = capability_fingerprint;
                }
                // The gateway answers `supported` + `blockers`; Core-shaped
                // peers answer `ok` + `state`. Accept either only when there
                // are zero blockers, and surface gateway blockers on rejection.
                let reason = reason.or_else(|| {
                    (!blockers.is_empty())
                        .then(|| format!("GATEWAY_BLOCKED: {}", blockers.join("; ")))
                });
                if !(ok || supported)
                    || !blockers.is_empty()
                    || matches!(
                        state,
                        ConfigReceiptStatus::Failed
                            | ConfigReceiptStatus::Unsupported
                            | ConfigReceiptStatus::Superseded
                    )
                {
                    if retryable && attempt == 0 {
                        continue;
                    }
                    let final_state = if state == ConfigReceiptStatus::Superseded {
                        "superseded"
                    } else {
                        "failed"
                    };
                    return GatewayDispatchOutcome {
                        state: final_state,
                        error: Some(
                            reason
                                .clone()
                                .unwrap_or_else(|| "GATEWAY_VALIDATE_REJECTED".into()),
                        ),
                        receipt: json!({
                            "block": block,
                            "state": final_state,
                            "supported": supported,
                            "blockers": blockers,
                            "reason": reason,
                            "retryable": retryable,
                            "evidence": evidence,
                            "gateway_boot_id": boot_id,
                            "state_revision": state_rev,
                        }),
                    };
                }
            }
            Ok(_) => {
                return GatewayDispatchOutcome {
                    state: "failed",
                    error: Some("GATEWAY_VALIDATE_UNEXPECTED".into()),
                    receipt: json!({ "block": block, "state": "failed" }),
                };
            }
            Err(e) => {
                return GatewayDispatchOutcome {
                    state: "failed",
                    error: Some(format!("GATEWAY_VALIDATE_FAILED: {e}")),
                    receipt: json!({ "block": block, "state": "failed", "reason": e }),
                };
            }
        }

        // 3. Dispatch ConfigApply and await terminal ConfigReceipt (Persisted -> Active).
        let operation_id = id::next("CFGOP");
        let mut rx = match hub.config_apply(ConfigApplyRequest {
            device: device.to_string(),
            core_node_id: core_node_id.to_string(),
            data_epoch,
            application_id: application_id.to_string(),
            operation_id: operation_id.clone(),
            desired_revision,
            block_generation: effective_gen,
            block,
            schema_version: 1,
            block_hash: block_hash.clone(),
            expected_gateway_boot_id: boot_id.clone(),
            expected_state_revision: state_rev,
            capability_fingerprint: cap_fp.clone(),
            values: values.clone(),
        }) {
            Ok(rx) => rx,
            Err(e) => {
                return GatewayDispatchOutcome {
                    state: "failed",
                    error: Some(format!("GATEWAY_APPLY_SEND_FAILED: {e}")),
                    receipt: json!({ "block": block, "state": "failed", "reason": e }),
                };
            }
        };

        let mut last_persisted_hash: Option<String> = None;
        let deadline = tokio::time::Instant::now() + apply_timeout_for(block);
        let should_retry;

        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                hub.remove_config_apply_waiter(&operation_id);
                return GatewayDispatchOutcome {
                    state: "failed",
                    error: Some("GATEWAY_RECEIPT_TIMEOUT".into()),
                    receipt: json!({
                        "block": block,
                        "operation_id": operation_id,
                        "state": "failed",
                        "reason": "timeout awaiting terminal config_receipt",
                        "persisted_hash": last_persisted_hash,
                    }),
                };
            }
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Some(GatewayFrame::ConfigReceipt {
                    state,
                    reason,
                    retryable,
                    gateway_boot_id,
                    state_revision,
                    persisted_hash,
                    active_hash,
                    active_values,
                    evidence,
                    ts,
                    ..
                })) => {
                    if persisted_hash.is_some() {
                        last_persisted_hash = persisted_hash.clone();
                    }
                    if !state.is_terminal() {
                        continue;
                    }
                    if state == ConfigReceiptStatus::Active {
                        return GatewayDispatchOutcome {
                            state: "applied",
                            error: None,
                            receipt: json!({
                                "block": block,
                                "operation_id": operation_id,
                                "block_generation": effective_gen,
                                "state": state,
                                "gateway_boot_id": gateway_boot_id,
                                "state_revision": state_revision,
                                "persisted_hash": last_persisted_hash,
                                "active_hash": active_hash,
                                "active_values": active_values,
                                "evidence": evidence,
                                "ts": ts,
                            }),
                        };
                    }
                    if retryable && attempt == 0 {
                        hub.remove_config_apply_waiter(&operation_id);
                        should_retry = true;
                        break;
                    }
                    hub.remove_config_apply_waiter(&operation_id);
                    let final_state = if state == ConfigReceiptStatus::Superseded {
                        "superseded"
                    } else {
                        "failed"
                    };
                    return GatewayDispatchOutcome {
                        state: final_state,
                        error: Some(
                            reason
                                .clone()
                                .unwrap_or_else(|| format!("GATEWAY_CONFIG_{state:?}")),
                        ),
                        receipt: json!({
                            "block": block,
                            "operation_id": operation_id,
                            "block_generation": effective_gen,
                            "state": state,
                            "reason": reason,
                            "retryable": retryable,
                            "gateway_boot_id": gateway_boot_id,
                            "state_revision": state_revision,
                            "persisted_hash": last_persisted_hash,
                            "active_hash": active_hash,
                            "active_values": active_values,
                            "evidence": evidence,
                            "ts": ts,
                        }),
                    };
                }
                Ok(Some(_)) => continue,
                Ok(None) => {
                    hub.remove_config_apply_waiter(&operation_id);
                    return GatewayDispatchOutcome {
                        state: "failed",
                        error: Some("GATEWAY_LINK_DROPPED".into()),
                        receipt: json!({
                            "block": block,
                            "operation_id": operation_id,
                            "state": "failed",
                            "reason": "waiter retired on link drop",
                        }),
                    };
                }
                Err(_) => {
                    hub.remove_config_apply_waiter(&operation_id);
                    return GatewayDispatchOutcome {
                        state: "failed",
                        error: Some("GATEWAY_RECEIPT_TIMEOUT".into()),
                        receipt: json!({
                            "block": block,
                            "operation_id": operation_id,
                            "state": "failed",
                            "reason": "timeout awaiting terminal config_receipt",
                            "persisted_hash": last_persisted_hash,
                        }),
                    };
                }
            }
        }
        if !should_retry {
            break;
        }
    }

    GatewayDispatchOutcome {
        state: "failed",
        error: Some("GATEWAY_DISPATCH_FAILED".into()),
        receipt: json!({ "block": block, "state": "failed" }),
    }
}

/// Dispatch one unit's `UnitAcousticProfile` over Gateway `config_apply_v2`
/// (`ConfigBlock::Acoustics`), using monotonic `revision * 10 + 1` generation
/// fencing compatible with `ConfigWorker`. Returns `saved_pending` honestly when
/// the device is offline or lacks v2 capability rather than inventing `"applied"`.
pub(crate) async fn dispatch_unit_acoustics_parts(
    store: &crate::store::Store,
    hub: &crate::gateway::DeviceHub,
    voice_settings: &crate::voice::VoiceSettings,
    device: &str,
    profile: &UnitAcousticProfile,
    is_new_write: bool,
) -> GatewayDispatchOutcome {
    if let Err(reason) = hub.supports_config_apply_v2(device, ConfigBlock::Acoustics) {
        return GatewayDispatchOutcome {
            state: "saved_pending",
            error: None,
            receipt: json!({
                "block": ConfigBlock::Acoustics,
                "state": "saved_pending",
                "reason": reason,
            }),
        };
    }

    let targets = match build_gateway_payload(
        "unit_acoustic_profiles",
        device,
        hub.kws_device_class(device),
        &json!({ device: profile }),
        None,
        Some(voice_settings),
        None,
        None,
        None,
        Some(profile),
    ) {
        Ok(t) => t,
        Err(e) => {
            return GatewayDispatchOutcome {
                state: "failed",
                error: Some(format!("{}: {}", e.code, e.detail)),
                receipt: json!({
                    "block": ConfigBlock::Acoustics,
                    "state": "failed",
                    "reason": e.detail,
                }),
            };
        }
    };
    let Some((block, values)) = targets.into_iter().next() else {
        return GatewayDispatchOutcome {
            state: "failed",
            error: Some("EMPTY_ACOUSTICS_PAYLOAD".into()),
            receipt: json!({ "block": ConfigBlock::Acoustics, "state": "failed" }),
        };
    };

    let (revision, data_epoch, core_node_id) = read_config_head(store);

    let desired_revision = if is_new_write {
        revision.saturating_add(1)
    } else {
        revision
    };
    let block_generation = desired_revision.saturating_mul(10).saturating_add(1);

    dispatch_block_v2_clamped(
        hub,
        device,
        &core_node_id,
        data_epoch,
        &format!("device_profile_{}", id::next("AC")),
        desired_revision,
        block_generation,
        block,
        values,
    )
    .await
}

/// Convenience wrapper for API handlers writing a new `UnitAcousticProfile`.
pub(crate) async fn dispatch_unit_acoustics(
    state: &crate::api::AppState,
    device: &str,
    profile: &UnitAcousticProfile,
) -> GatewayDispatchOutcome {
    dispatch_unit_acoustics_parts(
        &state.store,
        &state.hub,
        &state.voice.settings_snapshot(),
        device,
        profile,
        true,
    )
    .await
}

pub(super) fn read_config_head(store: &crate::store::Store) -> (u64, u64, String) {
    let (rev, epoch, node_id) = store
        .with(|c| {
            Ok(c.query_row(
                "SELECT revision, data_epoch, node_id FROM config_head WHERE id=1",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)? as u64,
                        r.get::<_, i64>(1)? as u64,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .unwrap_or((0, 0, String::new())))
        })
        .unwrap_or((0, 0, String::new()));
    let resolved_node = if !node_id.trim().is_empty() {
        node_id
    } else {
        std::env::var("HM_NODE_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                store
                    .config_get("core_id")
                    .ok()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "core".to_string())
    };
    (rev, epoch, resolved_node)
}

/// Resolve the effective `ReflexConfig` for `device` (`MG-P1-01` / `MG-P1-02`).
///
/// Merges `settings.effective_for(device).wake_words` into the saved reflex table
/// whenever:
/// 1. `device` has an explicit per-device `device_overrides[device].wake_words`, OR
/// 2. `REFLEX_KEY` has never been saved in SQLite and the effective wake words differ
///    from `default_wake_words()` (e.g. changed via global `PUT /api/v0/mode`).
pub(crate) fn resolve_reflex_config_for_device(
    store: &std::sync::Arc<crate::store::Store>,
    settings: &crate::voice::VoiceSettings,
    device: &str,
) -> std::result::Result<ReflexConfig, String> {
    let has_saved_reflex = store
        .config_get(crate::config::REFLEX_KEY)
        .ok()
        .flatten()
        .is_some();
    let mut cfg = crate::config::ConfigService::new(store.clone())
        .reflex()
        .map_err(|e| e.to_string())?;
    let eff = settings.effective_for(device);
    let dev_ov = settings.device_overrides.get(device);
    let has_dev_wake_override = dev_ov.and_then(|o| o.wake_words.as_ref()).is_some();
    let should_merge_wake = has_dev_wake_override
        || (!has_saved_reflex && eff.wake_words != crate::voice::default_wake_words());
    if should_merge_wake {
        cfg = merge_wake_phrases_into_reflex(Some(&cfg), &eff.wake_words, "reflex")
            .map_err(|e| e.detail)?;
    }
    let has_dev_retreat_override = dev_ov.and_then(|o| o.retreat_words.as_ref()).is_some();
    let should_merge_retreat = has_dev_retreat_override
        || (!has_saved_reflex && eff.retreat_words != crate::voice::default_retreat_words());
    if should_merge_retreat {
        cfg = merge_retreat_words_into_reflex(Some(&cfg), &eff.retreat_words, "reflex")
            .map_err(|e| e.detail)?;
    }
    Ok(cfg)
}

/// Dispatch the saved `ReflexConfig` (keywords + KWS sensitivity) over Gateway
/// `config_apply_v2` (`ConfigBlock::Kws`). Returns `(ReflexDeploy, note_json,
/// api_response_json)` matching the legacy `deploy_reflex` contract shape.
pub(crate) async fn dispatch_reflex_v2(
    store: &std::sync::Arc<crate::store::Store>,
    hub: &crate::gateway::DeviceHub,
    settings: &crate::voice::VoiceSettings,
    device: &str,
) -> std::result::Result<(crate::voice::ReflexDeploy, Value, Value), String> {
    dispatch_reflex_v2_inner(store, hub, settings, device, false).await
}

/// Reconnect reconciliation variant of [`dispatch_reflex_v2`]: inspects the
/// gateway's `ConfigState` preflight first and skips `ConfigValidate` /
/// `ConfigApply` when `ConfigBlock::Kws` is already `Active` with the exact
/// desired `block_hash`, preventing redundant `hm-kws` restarts on reconnect
/// (e.g. LX06 fresh-DB `0.20 / 2.50` reconciliation).
pub(crate) async fn dispatch_reflex_v2_reconcile(
    store: &std::sync::Arc<crate::store::Store>,
    hub: &crate::gateway::DeviceHub,
    settings: &crate::voice::VoiceSettings,
    device: &str,
) -> std::result::Result<(crate::voice::ReflexDeploy, Value, Value), String> {
    dispatch_reflex_v2_inner(store, hub, settings, device, true).await
}

async fn dispatch_reflex_v2_inner(
    store: &std::sync::Arc<crate::store::Store>,
    hub: &crate::gateway::DeviceHub,
    settings: &crate::voice::VoiceSettings,
    device: &str,
    skip_if_active_hash_matches: bool,
) -> std::result::Result<(crate::voice::ReflexDeploy, Value, Value), String> {
    let cfg = resolve_reflex_config_for_device(store, settings, device)?;
    let compiled = compile_keywords(&cfg)?;
    let hash = crate::config::fnv1a_hex(compiled.as_bytes());
    let words = compiled.lines().count() as u64;
    let (retreat_words, intents_hash) = reflex_intent_map(&cfg);
    let (kws_threshold, kws_score) = settings.effective_kws_for_with_defaults(
        device,
        hub.kws_device_class(device),
        hub.hello_kws_defaults(device),
    );
    let values = compile_kws_block(&cfg, Some(kws_threshold), Some(kws_score), "reflex")
        .map_err(|e| e.detail)?;

    let (revision, data_epoch, core_node_id) = read_config_head(store);
    let desired_revision = revision;
    let block_generation = desired_revision.saturating_mul(10).saturating_add(1);
    let sent_ms = id::now_ms();
    let app_id = format!("reflex_deploy_{}", id::next("KW"));
    let outcome = if skip_if_active_hash_matches {
        dispatch_block_v2_reconcile(
            hub,
            device,
            &core_node_id,
            data_epoch,
            &app_id,
            desired_revision,
            block_generation,
            ConfigBlock::Kws,
            values,
        )
        .await
    } else {
        dispatch_block_v2_clamped(
            hub,
            device,
            &core_node_id,
            data_epoch,
            &app_id,
            desired_revision,
            block_generation,
            ConfigBlock::Kws,
            values,
        )
        .await
    };
    if outcome.state != "applied" {
        return Err(outcome
            .error
            .unwrap_or_else(|| format!("config_apply_v2 kws {}", outcome.state)));
    }
    let acked_ms = id::now_ms();
    // Contract v0.33: `compile_kws_block` put the `intents` map in the values;
    // `dispatch_block_v2_inner` keeps it only for a gateway that declared
    // `kws_intents`. Say which one this was.
    let intents_carried = hub.device_supports(device, crate::gateway::KWS_INTENTS_CAPABILITY);
    let intents = reflex_intent_pairs(&cfg);
    let rec = crate::voice::ReflexDeploy {
        state: "applied".into(),
        hash: hash.clone(),
        sent_hash: hash.clone(),
        loaded_hash: Some(hash.clone()),
        loaded_ms: acked_ms,
        keywords: words,
        detail: format!("applied {words} words via config_apply_v2"),
        sent_ms,
        acked_ms,
        retreat_words_sent: retreat_words.len() as u32,
        local_exit: retreat_words.len() as u32,
        intents_hash: intents_hash.clone(),
        intents_hash_installed: intents_hash.clone(),
        local_exits: 0,
        last_local_exit: None,
        kws_threshold,
        kws_score,
        applied_threshold: kws_threshold as f32,
        applied_score: kws_score as f32,
        intents_carried,
    };
    let note = json!({
        "device": device,
        "hash": hash,
        "words": words,
        "bytes": compiled.len(),
        "retreat_words": retreat_words,
        "intents_hash": intents_hash,
        "intents": intents,
        "intents_carried": intents_carried,
        "kws_threshold": kws_threshold,
        "kws_score": kws_score,
        "via": "config_apply_v2",
    });
    let out = json!({
        "state": "applied",
        "hash": hash,
        "words": words,
        "device": device,
        "keywords_file": compiled,
        "retreat_words": retreat_words,
        "intents_hash": intents_hash,
        "intents": intents,
        "intents_carried": intents_carried,
        "kws_threshold": kws_threshold,
        "kws_score": kws_score,
        "via": "config_apply_v2",
        "receipt": outcome.receipt,
    });
    Ok((rec, note, out))
}

/// Dispatch reconnect `duplex_requested` intent over Gateway `config_apply_v2`
/// (`ConfigBlock::Duplex`).
pub(crate) async fn dispatch_duplex_v2(
    store: &crate::store::Store,
    hub: &crate::gateway::DeviceHub,
    device: &str,
    requested: &str,
) -> GatewayDispatchOutcome {
    let (revision, data_epoch, core_node_id) = read_config_head(store);
    let block_generation = revision.saturating_mul(10).saturating_add(1);
    dispatch_block_v2_clamped(
        hub,
        device,
        &core_node_id,
        data_epoch,
        &format!("reconnect_duplex_{}", id::next("DX")),
        revision,
        block_generation,
        ConfigBlock::Duplex,
        json!({ "duplex_requested": requested }),
    )
    .await
}

/// Dispatch reconnect `AudioEqConfig` over Gateway `config_apply_v2`
/// (`ConfigBlock::AudioEq`), reusing [`build_gateway_payload`].
pub(crate) async fn dispatch_audio_eq_v2(
    store: &std::sync::Arc<crate::store::Store>,
    hub: &crate::gateway::DeviceHub,
    device: &str,
) -> GatewayDispatchOutcome {
    // C2 slice 2: resolve the tone for THIS device (override, else household
    // row, else class/profile default). The old `unwrap_or_default()` here
    // also bypassed the `phicomm-r1` profile default on a read error — the
    // shared resolver keeps every fallback honest.
    let config = crate::config::ConfigService::new(store.clone());
    let class = hub.kws_device_class(device);
    let profile_default = store.runtime_profile().default_audio_eq();
    let (cfg, _source) = crate::config::resolve_device_audio_eq(
        config.device_audio_eq(device).unwrap_or(None),
        config.stored_audio_eq().unwrap_or(None),
        class,
        &profile_default,
    );
    let desired = serde_json::to_value(&cfg).unwrap_or_else(|_| json!({}));
    let targets = match build_gateway_payload(
        "audio_eq",
        device,
        hub.kws_device_class(device),
        &desired,
        None,
        None,
        None,
        None,
        None,
        None,
    ) {
        Ok(t) => t,
        Err(e) => {
            return GatewayDispatchOutcome {
                state: "failed",
                error: Some(format!("{}: {}", e.code, e.detail)),
                receipt: json!({
                    "block": ConfigBlock::AudioEq,
                    "state": "failed",
                    "reason": e.detail,
                }),
            };
        }
    };
    let Some((block, values)) = targets.into_iter().next() else {
        return GatewayDispatchOutcome {
            state: "failed",
            error: Some("EMPTY_AUDIO_EQ_PAYLOAD".into()),
            receipt: json!({ "block": ConfigBlock::AudioEq, "state": "failed" }),
        };
    };
    let (revision, data_epoch, core_node_id) = read_config_head(store);
    let block_generation = revision.saturating_mul(10).saturating_add(1);
    dispatch_block_v2_clamped(
        hub,
        device,
        &core_node_id,
        data_epoch,
        &format!("reconnect_audio_eq_{}", id::next("EQ")),
        revision,
        block_generation,
        block,
        values,
    )
    .await
}

/// Dispatch reconnect `DeviceLedConfig` over Gateway `config_apply_v2`
/// (`ConfigBlock::Led`), reusing [`build_led_payload`].
pub(crate) async fn dispatch_led_v2(
    store: &crate::store::Store,
    hub: &crate::gateway::DeviceHub,
    device: &str,
    led: &DeviceLedConfig,
) -> GatewayDispatchOutcome {
    let tz = store
        .config_get("node")
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|n| {
            n.get("led")
                .and_then(|l| l.get("timezone"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "Asia/Shanghai".to_string());
    let values = build_led_payload(led, &tz);
    let (revision, data_epoch, core_node_id) = read_config_head(store);
    let block_generation = revision.saturating_mul(10).saturating_add(1);
    dispatch_block_v2_clamped(
        hub,
        device,
        &core_node_id,
        data_epoch,
        &format!("reconnect_led_{}", id::next("LD")),
        revision,
        block_generation,
        ConfigBlock::Led,
        values,
    )
    .await
}

#[cfg(test)]
mod kws_device_family_tests {
    use super::*;
    use crate::voice::{DeviceVoiceOverrides, VoiceSettings};

    #[test]
    fn kws_config_delivery_uses_android_mobile_defaults_unless_overridden_and_keeps_dot2_global() {
        let mut voice = VoiceSettings {
            kws_threshold: 0.32,
            kws_score: 2.50,
            ..Default::default()
        };
        voice.device_overrides.insert(
            "android-custom".into(),
            DeviceVoiceOverrides {
                kws_threshold: Some(0.19),
                kws_score: Some(3.35),
                ..Default::default()
            },
        );
        voice.device_overrides.insert(
            "lx06-custom".into(),
            DeviceVoiceOverrides {
                kws_threshold: Some(0.17),
                kws_score: Some(2.8),
                ..Default::default()
            },
        );
        let reflex = ReflexConfig::default();
        let reflex_json = serde_json::to_value(&reflex).unwrap();
        let mode_desired = json!({
            "kws_threshold": 0.32,
            "kws_score": 2.50,
            "wake_words": ["你好小智"],
        });
        let mode_expected = json!({
            "kws_threshold": 0.25,
            "kws_score": 3.0,
            "wake_words": ["你好小智"],
        });

        // 1) Android device without per-device override -> 0.22 / 3.00 in both `reflex` and `mode` KWS blocks.
        let android_reflex = build_gateway_payload(
            "reflex",
            "android-sm-f9760-ae77",
            crate::voice::DeviceKwsClass::Android,
            &reflex_json,
            None,
            Some(&voice),
            Some(&reflex),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(android_reflex[0].0, ConfigBlock::Kws);
        assert_eq!(android_reflex[0].1["threshold"], json!(0.22));
        assert_eq!(android_reflex[0].1["score"], json!(3.0));

        let android_mode = build_gateway_payload(
            "mode",
            "android-sm-f9760-ae77",
            crate::voice::DeviceKwsClass::Android,
            &mode_desired,
            Some(&mode_expected),
            Some(&voice),
            Some(&reflex),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(android_mode[0].0, ConfigBlock::Kws);
        assert_eq!(android_mode[0].1["threshold"], json!(0.22));
        assert_eq!(android_mode[0].1["score"], json!(3.0));

        // 2) Android device WITH explicit per-device override -> honors override (0.19 / 3.35).
        let android_ov = build_gateway_payload(
            "mode",
            "android-custom",
            crate::voice::DeviceKwsClass::Android,
            &mode_desired,
            Some(&mode_expected),
            Some(&voice),
            Some(&reflex),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(android_ov[0].0, ConfigBlock::Kws);
        assert_eq!(android_ov[0].1["threshold"], json!(0.19));
        assert_eq!(android_ov[0].1["score"], json!(3.35));

        // 3) LX06 device without per-device override -> calibrated 0.20 / 2.50 (never inherits Dot2's 0.32).
        let lx06_reflex = build_gateway_payload(
            "reflex",
            "lx06",
            crate::voice::DeviceKwsClass::Lx06,
            &reflex_json,
            None,
            Some(&voice),
            Some(&reflex),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(lx06_reflex[0].0, ConfigBlock::Kws);
        assert_eq!(lx06_reflex[0].1["threshold"], json!(0.20));
        assert_eq!(lx06_reflex[0].1["score"], json!(2.5));

        let lx06_mode = build_gateway_payload(
            "mode",
            "lx06",
            crate::voice::DeviceKwsClass::Lx06,
            &mode_desired,
            Some(&mode_expected),
            Some(&voice),
            Some(&reflex),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(lx06_mode[0].0, ConfigBlock::Kws);
        assert_eq!(lx06_mode[0].1["threshold"], json!(0.20));
        assert_eq!(lx06_mode[0].1["score"], json!(2.5));

        // 4) LX06 device WITH explicit per-device override -> honors override (0.17 / 2.80).
        let lx06_ov = build_gateway_payload(
            "mode",
            "lx06-custom",
            crate::voice::DeviceKwsClass::Lx06,
            &mode_desired,
            Some(&mode_expected),
            Some(&voice),
            Some(&reflex),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(lx06_ov[0].0, ConfigBlock::Kws);
        assert_eq!(lx06_ov[0].1["threshold"], json!(0.17));
        assert_eq!(lx06_ov[0].1["score"], json!(2.8));

        // 5) Dot2 device without override -> keeps global 0.32 / 2.50 in both `reflex` and `mode`.
        let dot2_reflex = build_gateway_payload(
            "reflex",
            "dot2-d",
            crate::voice::DeviceKwsClass::Standard,
            &reflex_json,
            None,
            Some(&voice),
            Some(&reflex),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(dot2_reflex[0].0, ConfigBlock::Kws);
        assert_eq!(dot2_reflex[0].1["threshold"], json!(0.32));
        assert_eq!(dot2_reflex[0].1["score"], json!(2.5));

        let dot2_mode = build_gateway_payload(
            "mode",
            "dot2-d",
            crate::voice::DeviceKwsClass::Standard,
            &mode_desired,
            Some(&mode_expected),
            Some(&voice),
            Some(&reflex),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(dot2_mode[0].0, ConfigBlock::Kws);
        assert_eq!(dot2_mode[0].1["threshold"], json!(0.32));
        assert_eq!(dot2_mode[0].1["score"], json!(2.5));
    }
}

#[cfg(test)]
mod media_duck_delivery_tests {
    use super::*;
    use crate::voice::{DeviceVoiceOverrides, VoiceSettings};

    fn voice_with_slice(slice_on: bool) -> VoiceSettings {
        VoiceSettings {
            media_wake_slice: slice_on,
            ..Default::default()
        }
    }

    fn mode_json(slice: bool) -> Value {
        json!({ "media_wake_slice": slice })
    }

    fn acoustics_of(targets: &[(ConfigBlock, Value)]) -> Option<&Value> {
        targets
            .iter()
            .find(|(b, _)| *b == ConfigBlock::Acoustics)
            .map(|(_, v)| v)
    }

    #[test]
    fn explicit_media_duck_db_is_delivered_even_when_the_slice_is_off() {
        let prof = UnitAcousticProfile {
            media_duck_db: Some(-18.0),
            ..Default::default()
        };
        let desired = json!({ "dot2-d": prof });
        let targets = build_gateway_payload(
            "unit_acoustic_profiles",
            "dot2-d",
            crate::voice::DeviceKwsClass::Standard,
            &desired,
            None,
            Some(&voice_with_slice(false)),
            None,
            None,
            None,
            Some(&prof),
        )
        .unwrap();
        let values = acoustics_of(&targets).expect("acoustics block must be built");
        assert_eq!(values["media_duck_db"], json!(-18.0));
    }

    #[test]
    fn slice_on_with_no_explicit_depth_delivers_the_minus_twelve_default() {
        let prof = UnitAcousticProfile::default();
        let desired = json!({ "dot2-d": prof });
        let targets = build_gateway_payload(
            "unit_acoustic_profiles",
            "dot2-d",
            crate::voice::DeviceKwsClass::Standard,
            &desired,
            None,
            Some(&voice_with_slice(true)),
            None,
            None,
            None,
            Some(&prof),
        )
        .unwrap();
        let values = acoustics_of(&targets).expect("acoustics block must be built");
        assert_eq!(values["media_duck_db"], json!(-12.0));
    }

    #[test]
    fn slice_off_with_no_explicit_depth_omits_the_key_and_keeps_legacy_hash_shape() {
        let prof = UnitAcousticProfile::default();
        let desired = json!({ "dot2-d": prof });
        let targets = build_gateway_payload(
            "unit_acoustic_profiles",
            "dot2-d",
            crate::voice::DeviceKwsClass::Standard,
            &desired,
            None,
            Some(&voice_with_slice(false)),
            None,
            None,
            None,
            Some(&prof),
        )
        .unwrap();
        let values = acoustics_of(&targets).expect("acoustics block must be built");
        assert!(
            values.get("media_duck_db").is_none(),
            "omitted key keeps the gateway's persisted depth and the legacy payload hash: {values}"
        );
        // Byte-exact legacy shape (pre-P1-1 payloads are unchanged).
        let expected = json!({
            "volume_cap": 1.0,
            "mix_gain": 1.0,
            "onset_threshold_dbfs": -40.0,
            "mic_gain_offset_db": 0.0,
        });
        assert_eq!(*values, expected);
    }

    #[test]
    fn explicit_depth_survives_a_slice_on_device() {
        let prof = UnitAcousticProfile {
            media_duck_db: Some(-30.0),
            ..Default::default()
        };
        let desired = json!({ "dot2-d": prof });
        let targets = build_gateway_payload(
            "unit_acoustic_profiles",
            "dot2-d",
            crate::voice::DeviceKwsClass::Standard,
            &desired,
            None,
            Some(&voice_with_slice(true)),
            None,
            None,
            None,
            Some(&prof),
        )
        .unwrap();
        let values = acoustics_of(&targets).expect("acoustics block must be built");
        assert_eq!(values["media_duck_db"], json!(-30.0));
    }

    #[test]
    fn mode_slice_switch_on_schedules_one_acoustics_repush_with_the_default() {
        let prof = UnitAcousticProfile::default();
        let desired = mode_json(true);
        let expected = mode_json(false);
        let targets = build_gateway_payload(
            "mode",
            "dot2-d",
            crate::voice::DeviceKwsClass::Standard,
            &desired,
            Some(&expected),
            Some(&voice_with_slice(true)),
            None,
            None,
            None,
            Some(&prof),
        )
        .unwrap();
        let values = acoustics_of(&targets).expect("switch change must schedule the re-push");
        assert_eq!(values["media_duck_db"], json!(-12.0));
        assert_eq!(values["volume_cap"], json!(1.0));
    }

    #[test]
    fn mode_slice_switch_off_schedules_repush_without_the_key() {
        let prof = UnitAcousticProfile::default();
        let desired = mode_json(false);
        let expected = mode_json(true);
        let targets = build_gateway_payload(
            "mode",
            "dot2-d",
            crate::voice::DeviceKwsClass::Standard,
            &desired,
            Some(&expected),
            Some(&voice_with_slice(false)),
            None,
            None,
            None,
            Some(&prof),
        )
        .unwrap();
        let values = acoustics_of(&targets).expect("switch change must schedule the re-push");
        assert!(
            values.get("media_duck_db").is_none(),
            "OFF restores the gateway's persisted (None) depth: {values}"
        );
    }

    #[test]
    fn mode_slice_unchanged_never_schedules_an_acoustics_repush() {
        let prof = UnitAcousticProfile::default();
        let targets = build_gateway_payload(
            "mode",
            "dot2-d",
            crate::voice::DeviceKwsClass::Standard,
            &mode_json(true),
            Some(&mode_json(true)),
            Some(&voice_with_slice(true)),
            None,
            None,
            None,
            Some(&prof),
        )
        .unwrap();
        assert!(
            acoustics_of(&targets).is_none(),
            "no switch change, no acoustics push: {targets:?}"
        );
    }

    #[test]
    fn mode_slice_repush_requires_a_saved_profile_and_no_explicit_depth() {
        // No saved profile entry: never invent defaults for measured units.
        let targets = build_gateway_payload(
            "mode",
            "dot2-d",
            crate::voice::DeviceKwsClass::Standard,
            &mode_json(true),
            Some(&mode_json(false)),
            Some(&voice_with_slice(true)),
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert!(
            acoustics_of(&targets).is_none(),
            "no saved profile, no acoustics push: {targets:?}"
        );

        // Explicit depth: the switch never changes what is delivered.
        let prof = UnitAcousticProfile {
            media_duck_db: Some(-18.0),
            ..Default::default()
        };
        let targets = build_gateway_payload(
            "mode",
            "dot2-d",
            crate::voice::DeviceKwsClass::Standard,
            &mode_json(true),
            Some(&mode_json(false)),
            Some(&voice_with_slice(true)),
            None,
            None,
            None,
            Some(&prof),
        )
        .unwrap();
        assert!(
            acoustics_of(&targets).is_none(),
            "explicit depth is switch-independent, no re-push: {targets:?}"
        );
    }

    #[test]
    fn mode_first_job_without_expected_snapshot_does_not_repush() {
        let prof = UnitAcousticProfile::default();
        let targets = build_gateway_payload(
            "mode",
            "dot2-d",
            crate::voice::DeviceKwsClass::Standard,
            &mode_json(true),
            None,
            Some(&voice_with_slice(true)),
            None,
            None,
            None,
            Some(&prof),
        )
        .unwrap();
        assert!(
            acoustics_of(&targets).is_none(),
            "baseline unknown (expected=None), no change-detectable re-push: {targets:?}"
        );
    }

    #[test]
    fn per_device_override_wins_over_the_node_level_slice() {
        let prof = UnitAcousticProfile::default();
        let mut voice = VoiceSettings {
            media_wake_slice: false,
            ..Default::default()
        };
        voice.device_overrides.insert(
            "dot2-d".into(),
            DeviceVoiceOverrides {
                media_wake_slice: Some(true),
                ..Default::default()
            },
        );
        let desired = json!({
            "media_wake_slice": false,
            "device_overrides": { "dot2-d": { "media_wake_slice": true } }
        });
        let expected = json!({
            "media_wake_slice": false,
            "device_overrides": { "dot2-d": { "media_wake_slice": false } }
        });
        let targets = build_gateway_payload(
            "mode",
            "dot2-d",
            crate::voice::DeviceKwsClass::Standard,
            &desired,
            Some(&expected),
            Some(&voice),
            None,
            None,
            None,
            Some(&prof),
        )
        .unwrap();
        let values = acoustics_of(&targets).expect("override flip must schedule the re-push");
        assert_eq!(values["media_duck_db"], json!(-12.0));

        // And the unit_acoustic_profiles branch uses the same effective view.
        let desired = json!({ "dot2-d": UnitAcousticProfile::default() });
        let targets = build_gateway_payload(
            "unit_acoustic_profiles",
            "dot2-d",
            crate::voice::DeviceKwsClass::Standard,
            &desired,
            None,
            Some(&voice),
            None,
            None,
            None,
            Some(&UnitAcousticProfile::default()),
        )
        .unwrap();
        let values = acoustics_of(&targets).expect("acoustics block must be built");
        assert_eq!(values["media_duck_db"], json!(-12.0));
    }

    #[test]
    fn hello_kws_defaults_shape_gateway_payload_without_new_device_class() {
        let mut voice = crate::voice::VoiceSettings {
            kws_threshold: 0.32,
            kws_score: 2.5,
            ..Default::default()
        };
        voice.device_overrides.insert(
            "custom-ov".into(),
            crate::voice::DeviceVoiceOverrides {
                kws_threshold: Some(0.14),
                kws_score: Some(2.8),
                ..Default::default()
            },
        );
        let reflex = serde_json::to_value(ReflexConfig::default()).unwrap();

        let self_declared = build_gateway_payload_with_kws_defaults(
            "reflex",
            "custom-esp32",
            crate::voice::DeviceKwsClass::Standard,
            (Some(0.19), Some(2.1)),
            &reflex,
            None,
            Some(&voice),
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let kws = self_declared
            .iter()
            .find(|(b, _)| *b == ConfigBlock::Kws)
            .map(|(_, v)| v)
            .unwrap();
        assert_eq!(kws["threshold"], json!(0.19));
        assert_eq!(kws["score"], json!(2.1));

        let overridden = build_gateway_payload_with_kws_defaults(
            "reflex",
            "custom-ov",
            crate::voice::DeviceKwsClass::Standard,
            (Some(0.19), Some(2.1)),
            &reflex,
            None,
            Some(&voice),
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let kws_ov = overridden
            .iter()
            .find(|(b, _)| *b == ConfigBlock::Kws)
            .map(|(_, v)| v)
            .unwrap();
        assert_eq!(kws_ov["threshold"], json!(0.14));
        assert_eq!(kws_ov["score"], json!(2.8));
    }
}
