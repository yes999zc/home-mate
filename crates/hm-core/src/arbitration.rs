//! Wake arbitration (2026-11-15): one phrase, five speakers, one answer.
//!
//! The problem is a consequence of the fleet becoming uniform: every speaker
//! in the house runs the same wake word and the same word list, so a person
//! saying 「你好小智」 in the living room wakes the bedroom one too. Before
//! this module the household answered N times (dot2-e answered the television
//! from another room, 2026-11-15).
//!
//! The rule is the user's (2026-11-14): **first come first served, plus an
//! acoustic fallback**. It is decided from SPATIAL evidence — when each node
//! heard the phrase and how loud it was — and never from the wake word, a
//! device name or a designated judge:
//!
//! - Every node that spots the phrase publishes one CLAIM: `heard_ms` (the
//!   wall clock at which the phrase's last audio reached it, `ts - lag_ms`)
//!   and `rms_dbfs` (the peak post-AEC level over the phrase).
//! - Claims are exchanged symmetrically: each node POSTs its claim to every
//!   peer (`/api/v0/fleet/wake`) and answers with its own, so one round trip
//!   gives both sides the same evidence. There is no arbiter process and no
//!   leader: [`decide`] is a pure function, so identical inputs give the
//!   identical winner on every node.
//! - The earliest claim wins. Claims within [`TIE_MS`] of the earliest are
//!   "simultaneous", and then the loudest wins if it is louder by at least
//!   [`LOUDER_DB`]; if the acoustics cannot separate them either, a fixed
//!   order decides and the fact is recorded as a tiebreak (never silently).
//!
//! Claims further apart than [`COALESCE_MS`] describe DIFFERENT utterances
//! (two people, two rooms, seconds apart) and never compete — each of those
//! should be answered in its own room.
//!
//! Degradation is explicit: a node with no peers, or whose peers do not
//! answer, behaves exactly as before this module existed (local answer, no
//! added latency) and records `arbitration_unavailable`. Nothing here can
//! delay a retreat/stop: those never reach this module (see `on_keyword`).

use crate::fleet::FleetService;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Two claims this close are the same utterance heard twice (2400 ms covers
/// the measured 1.3–1.4 s cross-room detection spread across Dot2 rooms).
pub const COALESCE_MS: i64 = 2400;
/// Max tracked peer clock entries and cold-start one-way skew clamp (#241).
pub const MAX_PEER_CLOCKS: usize = 64;
pub const MAX_COLD_CLOCK_OFFSET_MS: i64 = 60_000;
/// Claims this close were "heard at the same moment" — time cannot separate
/// them, so loudness gets the vote.
pub const TIE_MS: i64 = 150;
/// How much louder the later claim must be to overturn "first".
pub const LOUDER_DB: f32 = 3.0;
/// Absolute loudness floor (dBFS) required before loudness is treated as
/// sufficient spatial evidence. Below this floor, claims are too quiet to
/// reliably separate rooms and fall through to arrival-time comparison.
pub const MIN_LOUDNESS_EVIDENCE_DBFS: f32 = -50.0;
/// Minimum near-end SNR (dB) required for a claim's loudness to be trusted.
pub const MIN_SNR_DB: f32 = 6.0;
/// How long a node waits for peer claims before acting (320 ms, plus late
/// claims up to [`COALESCE_MS`] via [`Arbiter::late_claims`]).
pub const WINDOW_MS: u64 = 320;

/// One node's report of hearing the wake phrase.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    pub device: String,
    /// `ts - lag_ms` on the reporting node: when the phrase's last audio
    /// reached that microphone. Wall clock, so comparable across nodes that
    /// are NTP-synced (all of them are: ntpd runs on every node).
    pub heard_ms: i64,
    /// Peak post-AEC level over the phrase. `None` = this node does not
    /// measure levels (an older firmware); such a claim can win on time but
    /// never on loudness, which is the honest reading.
    #[serde(default)]
    pub rms_dbfs: Option<f32>,
    /// Whether this node's `mic_gain_offset_db` has been field-calibrated.
    /// When any measured claim is uncalibrated, loudness wins are recorded as
    /// [`Why::LouderUncalibrated`] instead of [`Why::Louder`].
    #[serde(default)]
    pub calibrated: bool,
    /// Display-only room label for the winning device (`winner_room`).
    /// Never weights or orders the arbitration decision.
    #[serde(default)]
    pub room: String,
    /// Which word was spotted (they are all the wake word today, but the
    /// claim says what it was rather than assuming).
    #[serde(default)]
    pub word: String,
    /// Near-end SNR (dB) measured by the gateway, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snr_db: Option<f32>,
    /// True if the microphone signal clipped during the detection window.
    #[serde(default)]
    pub clipped: bool,
    /// Gateway echo-health state ("healthy", "degraded", ...) when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub echo_health: Option<String>,
    /// Acoustic profile version used by the gateway when computing levels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_version: Option<String>,
    /// True when this device's room currently owns an active voice session
    /// (grants `SESSION_STICKY_BONUS_DB` continuity priority).
    #[serde(default)]
    pub session_sticky: bool,
    /// Bounded half-RTT clock alignment uncertainty (ms) after normalizing a
    /// peer's `heard_ms` into local wall-clock time (#76 / #171). `None` means
    /// no RTT clock-offset alignment was applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_error_ms: Option<u64>,
    /// Sender wall-clock timestamp stamped by `FleetService::wake_claim` right
    /// before HTTP transmit so cold-start receivers can normalize `heard_ms`
    /// on the first packet without waiting for a prior RTT round (#76 / #171).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at_ms: Option<i64>,
    /// Whether a passive `NearEndPresence` claim (`word == ""`) is actually
    /// capable of waking on this utterance (e.g. `proactive_asr_wake == true`
    /// or active room voice session). `Some(false)` marks a non-wake-capable
    /// passive claim that must never veto an active KWS wake into dual silence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passive_wake_capable: Option<bool>,
    /// Explicit household acoustic domain opt-in for stationary/configured
    /// mobile-profile gateways (e.g. an Android box with per-device
    /// `wake_arbitration: enforce|observe` or an assigned household room).
    /// When `None`, peers infer household membership from `profile_version`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub household_domain: Option<bool>,
}

impl Claim {
    pub fn new(device: impl Into<String>, heard_ms: i64, rms_dbfs: Option<f32>) -> Self {
        Self {
            device: device.into(),
            heard_ms,
            rms_dbfs,
            calibrated: false,
            room: String::new(),
            word: String::new(),
            snr_db: None,
            clipped: false,
            echo_health: None,
            profile_version: None,
            session_sticky: false,
            clock_error_ms: None,
            sent_at_ms: None,
            passive_wake_capable: None,
            household_domain: None,
        }
    }

    pub fn with_calibrated(mut self, calibrated: bool) -> Self {
        self.calibrated = calibrated;
        self
    }

    pub fn with_room(mut self, room: impl Into<String>) -> Self {
        self.room = room.into();
        self
    }

    pub fn with_word(mut self, word: impl Into<String>) -> Self {
        self.word = word.into();
        self
    }

    pub fn with_snr_db(mut self, snr_db: Option<f32>) -> Self {
        self.snr_db = snr_db;
        self
    }

    #[cfg(test)]
    pub fn with_clipped(mut self, clipped: bool) -> Self {
        self.clipped = clipped;
        self
    }

    #[cfg(test)]
    pub fn with_echo_health(mut self, echo_health: Option<String>) -> Self {
        self.echo_health = echo_health;
        self
    }

    #[cfg(test)]
    pub fn with_profile_version(mut self, profile_version: Option<String>) -> Self {
        self.profile_version = profile_version;
        self
    }

    pub fn with_session_sticky(mut self, session_sticky: bool) -> Self {
        self.session_sticky = session_sticky;
        self
    }

    pub fn with_clock_error_ms(mut self, clock_error_ms: Option<u64>) -> Self {
        self.clock_error_ms = clock_error_ms;
        self
    }

    pub fn with_passive_wake_capable(mut self, capable: Option<bool>) -> Self {
        self.passive_wake_capable = capable;
        self
    }

    #[cfg(test)]
    pub fn with_household_domain(mut self, opted_in: Option<bool>) -> Self {
        self.household_domain = opted_in;
        self
    }
}

/// Why the winner won. Recorded, never inferred later from the margins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// Nobody was within [`TIE_MS`]: the earliest claim.
    First,
    /// Loudness decided the winner with all measured claims calibrated.
    Louder,
    /// Loudness decided the winner, but at least one measured claim is
    /// uncalibrated (`!calibrated`).
    LouderUncalibrated,
    /// Active room session continuity (`session_sticky`) decided the winner.
    SessionSticky,
    /// Peers lacked comparable acoustic level evidence (missing `rms_dbfs`,
    /// clipped/degraded/low-SNR exclusion, or `profile_version` mismatch),
    /// so arrival time decided.
    IncompleteFallback,
    /// Time and loudness both failed to separate the leaders: the fixed order
    /// decided.
    TieBreak,
    /// This node is the only claimant (no peers answered, or none of them
    /// heard the phrase).
    Solo,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub winner: Claim,
    pub why: Why,
    /// Winner vs the strongest OTHER claim: how much earlier (ms, positive =
    /// winner was earlier) and how much louder (dB, positive = winner was
    /// louder). `None` for a solo decision.
    pub margin_ms: Option<i64>,
    pub margin_db: Option<f32>,
    /// How many claims were considered (the coalesced phrase).
    pub considered: usize,
}

/// Decide around OUR OWN claim: the question a node asks is "who else heard
/// the phrase I just heard", so the anchor is the local detection, never the
/// earliest claim in the set.
///
/// This is a fix, not a refinement (dot2-b, 2026-11-15 23:38): a claim from an
/// EARLIER utterance in the same round became the leader, everything local was
/// then "too late" to be the same phrase, the local node lost to a phrase it
/// never heard, and the wrong room answered — three times in a row.
pub fn decide_around(local: &Claim, claims: &[Claim], preferred: &[String]) -> Option<Decision> {
    let cluster: Vec<Claim> = claims
        .iter()
        .filter(|c| (c.heard_ms - local.heard_ms).abs() <= COALESCE_MS)
        .cloned()
        .collect();
    if cluster.is_empty() {
        return decide_inner(std::slice::from_ref(local), preferred, false);
    }
    // Skip the redundant `first_ms` coalesce re-filtering inside `decide_inner`:
    // `cluster` is already coalesced around `local`, and re-filtering around
    // `min(heard_ms)` breaks symmetry for 3+ speakers at window edges.
    decide_inner(&cluster, preferred, false)
}

/// The whole policy. Pure: same claims + same order ⇒ same winner, on every
/// node in the house.
///
/// `preferred` is the fixed fallback order (device ids). It exists so a
/// genuine tie is decided by a rule every node can compute rather than by
/// clock jitter; an empty list falls back to lexicographic device id, which
/// is just as fixed.
pub fn decide(claims: &[Claim], preferred: &[String]) -> Option<Decision> {
    decide_inner(claims, preferred, true)
}

fn decide_inner(claims: &[Claim], preferred: &[String], coalesce: bool) -> Option<Decision> {
    if claims.is_empty() {
        return None;
    }
    // 1. Coalesce: only the claims that belong to the SAME utterance compete.
    let mut group: Vec<&Claim> = if coalesce {
        let first_ms = claims.iter().map(|c| c.heard_ms).min().unwrap();
        claims
            .iter()
            .filter(|c| (c.heard_ms - first_ms).abs() <= COALESCE_MS)
            .collect()
    } else {
        claims.iter().collect()
    };
    if group.is_empty() {
        return None;
    }
    group.sort_by(|a, b| {
        a.heard_ms
            .cmp(&b.heard_ms)
            .then_with(|| a.device.cmp(&b.device))
    });

    // Drop non-wake-capable passive claims (`word == ""` and
    // `passive_wake_capable == Some(false)`) whenever at least one wake-capable
    // claim exists, so an idle speaker with `proactive_asr_wake = false` (or a
    // legacy peer whose passive capability is unverified) can never veto an
    // active KWS wake into household-wide dual silence.
    let wake_capable: Vec<&Claim> = group
        .iter()
        .copied()
        .filter(|c| !(c.word.trim().is_empty() && c.passive_wake_capable == Some(false)))
        .collect();
    if !wake_capable.is_empty() {
        group = wake_capable;
    }

    if group.len() == 1 {
        return Some(Decision {
            winner: group[0].clone(),
            why: Why::Solo,
            margin_ms: None,
            margin_db: None,
            considered: 1,
        });
    }

    // 2. LOUDNESS FIRST (user decision 2026-11-15, after measuring). The same
    //    phrase reaches every microphone at once, but each model fires when
    //    ITS confidence crosses the bar — measured 1.3–1.4 s of spread between
    //    rooms. Arrival time is therefore noise for ranking rooms, while the
    //    level is the spatial fact ("who is in the room with the person").
    //
    //    The louder claim wins when it is louder by LOUDER_DB; when the
    //    acoustics cannot separate them, arrival time decides; when even that
    //    is identical, a fixed order does and the record says `tie_break`.
    //    A claim without a level never wins on loudness (it cannot prove one).
    let margin_vs = |w: &Claim, r: &Claim| -> (Option<i64>, Option<f32>) {
        (
            Some(r.heard_ms - w.heard_ms),
            match (w.rms_dbfs, r.rms_dbfs) {
                (Some(a), Some(b)) => Some(a - b),
                _ => None,
            },
        )
    };
    let margin_of = |w: &Claim| -> (Option<i64>, Option<f32>) {
        let other = group
            .iter()
            .copied()
            .filter(|c| c.device != w.device)
            .min_by_key(|c| c.heard_ms);
        match other {
            Some(r) => margin_vs(w, r),
            None => (None, None),
        }
    };

    let distinct_profiles: std::collections::BTreeSet<&str> = group
        .iter()
        .filter_map(|c| {
            c.profile_version
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .collect();
    let profile_mismatch = distinct_profiles.len() > 1
        || (!distinct_profiles.is_empty()
            && group.iter().any(|c| {
                c.profile_version
                    .as_deref()
                    .map(str::trim)
                    .is_none_or(str::is_empty)
            }));
    // Cross-profile claims can compare loudness once every peer in the group
    // has an explicitly calibrated mic gain (`calibrated == true`).
    let effective_profile_mismatch = profile_mismatch && !group.iter().all(|c| c.calibrated);

    let loudness_eligible = |c: &Claim| -> Option<f32> {
        if c.clipped {
            return None;
        }
        if let Some(ref health) = c.echo_health {
            let trimmed = health.trim();
            if !matches!(trimmed, "" | "healthy" | "unknown" | "idle_unlocked") {
                return None;
            }
        }
        if let Some(snr) = c.snr_db {
            if !snr.is_finite() || snr < MIN_SNR_DB || snr > 120.0 {
                return None;
            }
        }
        c.rms_dbfs
            .filter(|db| db.is_finite() && (-200.0..=30.0).contains(db))
    };

    let effective_level = |c: &Claim, raw: f32| -> f32 {
        raw + if c.session_sticky {
            crate::sovereignty::SESSION_STICKY_BONUS_DB
        } else {
            0.0
        }
    };

    let mut levels: Vec<(&Claim, f32, f32)> = if effective_profile_mismatch {
        Vec::new()
    } else {
        group
            .iter()
            .copied()
            .filter_map(|c| loudness_eligible(c).map(|db| (c, db, effective_level(c, db))))
            .collect()
    };

    let is_passive = |c: &Claim| c.word.trim().is_empty();
    let valid_rms = |c: &Claim| -> Option<f32> {
        c.rms_dbfs
            .filter(|db| db.is_finite() && (-200.0..=30.0).contains(db))
    };
    let max_active_raw = group
        .iter()
        .filter(|c| !is_passive(c))
        .filter_map(|c| valid_rms(c))
        .fold(None::<f32>, |acc, db| Some(acc.map_or(db, |a| a.max(db))));
    // A passive claim (`word == ""`) may only outcompete active KWS claims on
    // loudness if its raw level clears `MIN_LOUDNESS_EVIDENCE_DBFS` and beats
    // every active claim's raw level by at least `LOUDER_DB` (never via the
    // +4 dB `session_sticky` bonus). A passive claim failing that bar must not
    // hijack `levels[0]` / Step 3 `top`, suppress active-vs-active loudness
    // separation, or steal via `sticky_only` narrowing.
    let passive_blocked_by_active = |c: &Claim, raw: f32| -> bool {
        is_passive(c)
            && max_active_raw
                .is_some_and(|act| raw < MIN_LOUDNESS_EVIDENCE_DBFS || raw < act + LOUDER_DB)
    };

    let blocked_passive_claim = |c: &Claim| -> bool {
        loudness_eligible(c).is_some_and(|raw| passive_blocked_by_active(c, raw))
    };
    let all_others_blocked_passive = |loudest_dev: &str| -> bool {
        group
            .iter()
            .all(|c| c.device == loudest_dev || blocked_passive_claim(c))
    };

    if levels.len() >= 2 {
        levels.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
        let contending: Vec<(&Claim, f32, f32)> = levels
            .iter()
            .copied()
            .filter(|(c, raw, _)| !passive_blocked_by_active(c, *raw))
            .collect();
        let pair = if contending.len() >= 2 {
            Some((contending[0], contending[1], contending.as_slice(), false))
        } else if contending.len() == 1 && all_others_blocked_passive(&contending[0].0.device) {
            let loudest = contending[0];
            // Only compare a lone contending (active) claim against blocked passive
            // peers when NO other non-blocked claim lacks loudness evidence, and
            // rank/compare blocked passive peers by RAW level so a blocked passive
            // claim's +4 dB `session_sticky` bonus never suppresses `Why::Louder`
            // or overrides a louder non-sticky passive runner-up.
            levels
                .iter()
                .copied()
                .filter(|(c, _, _)| c.device != loudest.0.device)
                .max_by(|a, b| {
                    a.1.total_cmp(&b.1)
                        .then_with(|| b.0.heard_ms.cmp(&a.0.heard_ms))
                        .then_with(|| b.0.device.cmp(&a.0.device))
                })
                .map(|runner_up| (loudest, runner_up, levels.as_slice(), true))
        } else {
            None
        };
        if let Some((
            (loudest, loudest_raw, loudest_eff),
            (runner_up, second_raw, second_eff),
            pool,
            runner_up_is_blocked_passive,
        )) = pair
        {
            let runner_up_cmp = if runner_up_is_blocked_passive {
                second_raw
            } else {
                second_eff
            };
            if loudest_raw >= MIN_LOUDNESS_EVIDENCE_DBFS && loudest_eff - runner_up_cmp >= LOUDER_DB
            {
                let best_other_raw = pool
                    .iter()
                    .filter(|(c, _, _)| c.device != loudest.device)
                    .map(|(_, raw, _)| *raw)
                    .fold(f32::NEG_INFINITY, f32::max);
                let sticky_decided =
                    loudest.session_sticky && (loudest_raw - best_other_raw) < LOUDER_DB;
                let why = if sticky_decided {
                    Why::SessionSticky
                } else if pool.iter().any(|(c, _, _)| !c.calibrated) {
                    Why::LouderUncalibrated
                } else {
                    Why::Louder
                };
                let (m_ms, m_db) = margin_vs(loudest, runner_up);
                return Some(Decision {
                    winner: loudest.clone(),
                    why,
                    margin_ms: m_ms,
                    margin_db: m_db,
                    considered: group.len(),
                });
            }
        }
    }

    let contending_levels: Vec<(&Claim, f32, f32)> = levels
        .iter()
        .copied()
        .filter(|(c, raw, _)| !passive_blocked_by_active(c, *raw))
        .collect();
    let sole_contender_vs_blocked_passives =
        contending_levels.len() == 1 && all_others_blocked_passive(&contending_levels[0].0.device);
    let mut incomplete_evidence = effective_profile_mismatch
        || levels.len() < 2
        || (contending_levels.len() < 2 && !sole_contender_vs_blocked_passives);

    // 3. The loudest two measured claims are within LOUDER_DB (or below
    //    MIN_LOUDNESS_EVIDENCE_DBFS), or peers lack comparable level evidence.
    //    When uncalibrated heterogeneous hardware profiles mix in the same
    //    round (e.g. Dot2 + LX06), prune claims that are clearly dominated
    //    (>= LOUDER_DB) by a SAME-profile peer before falling back to
    //    cross-profile arrival time, so one mixed-model peer never lets a
    //    quiet far-room Dot2 beat a loud near-room Dot2.
    let mut tier: Vec<&Claim> = if effective_profile_mismatch {
        let mut dominated: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for pv in &distinct_profiles {
            let pv_max_active_raw = group
                .iter()
                .filter(|c| {
                    c.profile_version
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|p| p == *pv)
                        && !is_passive(c)
                })
                .filter_map(|c| valid_rms(c))
                .fold(None::<f32>, |acc, db| Some(acc.map_or(db, |a| a.max(db))));
            let pv_passive_blocked = |c: &Claim, raw: f32| -> bool {
                is_passive(c)
                    && pv_max_active_raw.is_some_and(|act| {
                        raw < MIN_LOUDNESS_EVIDENCE_DBFS || raw < act + LOUDER_DB
                    })
            };
            let mut sub: Vec<(&Claim, f32, f32)> = group
                .iter()
                .copied()
                .filter(|c| {
                    c.profile_version
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|p| p == *pv)
                })
                .filter_map(|c| loudness_eligible(c).map(|db| (c, db, effective_level(c, db))))
                .collect();
            for &(c, raw, _) in &sub {
                if pv_passive_blocked(c, raw) {
                    dominated.insert(c.device.as_str());
                }
            }
            sub.retain(|(c, raw, _)| !pv_passive_blocked(c, *raw));
            if sub.len() < 2 {
                continue;
            }
            sub.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            for (i, &(dom, dom_raw, dom_eff)) in sub.iter().enumerate() {
                if dom_raw < MIN_LOUDNESS_EVIDENCE_DBFS || dominated.contains(dom.device.as_str()) {
                    continue;
                }
                for &(other, other_raw, other_eff) in &sub[i + 1..] {
                    let passive_dominance_blocked =
                        is_passive(dom) && !is_passive(other) && dom_raw < other_raw + LOUDER_DB;
                    if !passive_dominance_blocked && dom_eff - other_eff >= LOUDER_DB {
                        dominated.insert(other.device.as_str());
                    }
                }
            }
        }
        let survivors: Vec<&Claim> = group
            .iter()
            .copied()
            .filter(|c| !dominated.contains(c.device.as_str()))
            .collect();
        // Cross-profile weak-signal guard for opted-in mobile-profile gateways
        // (`android-v2`): when a fixed household speaker array hears a clear
        // above-floor active KWS wake (`>= MIN_LOUDNESS_EVIDENCE_DBFS`), prune
        // any opted-in mobile-profile claim whose raw level is sub-floor bleed
        // (`< MIN_LOUDNESS_EVIDENCE_DBFS`, e.g. -63 dBFS AGC-boosted KWS) while
        // preserving cross-array (`dot2` vs `lx06`) profile isolation untouched.
        let has_above_floor_fixed_active = survivors.iter().any(|c| {
            !is_passive(c)
                && !crate::gateway::DeviceHub::is_mobile_profile_version(
                    c.profile_version.as_deref(),
                )
                && loudness_eligible(c).is_some_and(|raw| raw >= MIN_LOUDNESS_EVIDENCE_DBFS)
        });
        let survivors: Vec<&Claim> = if has_above_floor_fixed_active {
            let kept: Vec<&Claim> = survivors
                .iter()
                .copied()
                .filter(|c| {
                    !crate::gateway::DeviceHub::is_mobile_profile_version(
                        c.profile_version.as_deref(),
                    ) || valid_rms(c).is_none_or(|raw| raw >= MIN_LOUDNESS_EVIDENCE_DBFS)
                })
                .collect();
            if kept.is_empty() {
                survivors
            } else {
                kept
            }
        } else {
            survivors
        };
        if survivors.is_empty() {
            group.clone()
        } else {
            survivors
        }
    } else if incomplete_evidence {
        let non_blocked: Vec<&Claim> = group
            .iter()
            .copied()
            .filter(|c| loudness_eligible(c).is_none_or(|raw| !passive_blocked_by_active(c, raw)))
            .collect();
        if non_blocked.is_empty() {
            group.clone()
        } else {
            non_blocked
        }
    } else {
        match contending_levels
            .iter()
            .filter(|(_, raw, _)| *raw >= MIN_LOUDNESS_EVIDENCE_DBFS)
            .map(|(_, _, eff)| *eff)
            .fold(None::<f32>, |best, db| match best {
                Some(b) if b >= db => best,
                _ => Some(db),
            }) {
            Some(top) => group
                .iter()
                .copied()
                .filter(|c| {
                    loudness_eligible(c).is_some_and(|raw| {
                        !passive_blocked_by_active(c, raw)
                            && raw >= MIN_LOUDNESS_EVIDENCE_DBFS
                            && top - effective_level(c, raw) < LOUDER_DB
                    })
                })
                .collect(),
            None => {
                let non_blocked: Vec<&Claim> = group
                    .iter()
                    .copied()
                    .filter(|c| {
                        loudness_eligible(c).is_none_or(|raw| !passive_blocked_by_active(c, raw))
                    })
                    .collect();
                if non_blocked.is_empty() {
                    group.clone()
                } else {
                    non_blocked
                }
            }
        }
    };
    let mut sticky_tier_narrowed = false;
    let sticky_only: Vec<&Claim> = tier.iter().copied().filter(|c| c.session_sticky).collect();
    let tier_has_active_kws = tier.iter().any(|c| !is_passive(c));
    let sticky_has_active_kws = sticky_only.iter().any(|c| !is_passive(c));
    let sticky_beats_tier_active_raw =
        if !effective_profile_mismatch && tier_has_active_kws && !sticky_has_active_kws {
            let best_sticky_raw = sticky_only
                .iter()
                .filter_map(|c| loudness_eligible(c))
                .fold(f32::NEG_INFINITY, f32::max);
            let best_tier_active_raw = tier
                .iter()
                .filter(|c| !is_passive(c))
                .filter_map(|c| valid_rms(c))
                .fold(None::<f32>, |acc, db| Some(acc.map_or(db, |a| a.max(db))));
            best_sticky_raw >= MIN_LOUDNESS_EVIDENCE_DBFS
                && best_tier_active_raw.is_some_and(|act| best_sticky_raw >= act + LOUDER_DB)
        } else {
            false
        };
    if !sticky_only.is_empty()
        && sticky_only.len() < tier.len()
        && (!tier_has_active_kws || sticky_has_active_kws || sticky_beats_tier_active_raw)
    {
        tier = sticky_only;
        sticky_tier_narrowed = true;
    }
    let max_tier_raw = tier
        .iter()
        .filter_map(|c| loudness_eligible(c))
        .fold(f32::NEG_INFINITY, f32::max);
    let kws_only: Vec<&Claim> = tier
        .iter()
        .copied()
        .filter(|c| !c.word.trim().is_empty())
        .collect();
    if !kws_only.is_empty() {
        tier = kws_only;
    } else if !sticky_tier_narrowed {
        let rescued: Vec<&Claim> = group
            .iter()
            .copied()
            .filter(|c| {
                !c.word.trim().is_empty()
                    && c.rms_dbfs
                        .filter(|v| v.is_finite() && (-200.0..=30.0).contains(v))
                        .is_none_or(|act| max_tier_raw < act + LOUDER_DB)
            })
            .collect();
        if !rescued.is_empty() {
            tier = rescued;
            incomplete_evidence = true;
        }
    }
    let leader = pick_earliest(&tier, preferred);
    let exact: Vec<&Claim> = tier
        .iter()
        .copied()
        .filter(|c| {
            // Use `max` (not `sum`) so every observer node in a 3+ speaker
            // household evaluates the exact same uncertainty window regardless
            // of which peer is local (`error=0`) vs remote (`error=E`).
            let uncertainty = leader
                .clock_error_ms
                .unwrap_or(0)
                .max(c.clock_error_ms.unwrap_or(0)) as i64;
            (c.heard_ms - leader.heard_ms).abs() <= uncertainty
        })
        .collect();
    let (winner, why) = if exact.len() > 1 {
        (pick_fixed_order(&exact, preferred).clone(), Why::TieBreak)
    } else if sticky_tier_narrowed {
        (leader.clone(), Why::SessionSticky)
    } else if incomplete_evidence {
        (leader.clone(), Why::IncompleteFallback)
    } else {
        (
            leader.clone(),
            if group.len() == 1 {
                Why::Solo
            } else {
                Why::First
            },
        )
    };
    let (m_ms, m_db) = margin_of(&winner);
    Some(Decision {
        winner,
        why,
        margin_ms: m_ms,
        margin_db: m_db,
        considered: group.len(),
    })
}

/// Earliest claim; equal arrivals go to the fixed order so the answer never
/// depends on array order.
fn pick_earliest<'a>(group: &[&'a Claim], preferred: &[String]) -> &'a Claim {
    let first_ms = group[0].heard_ms;
    let same: Vec<&Claim> = group
        .iter()
        .copied()
        .filter(|c| c.heard_ms == first_ms)
        .collect();
    pick_fixed_order(&same, preferred)
}

/// The fixed fallback: `preferred` order when it names the devices, then
/// lexicographic id so the answer never depends on hash or arrival order.
fn pick_fixed_order<'a>(tied: &[&'a Claim], preferred: &[String]) -> &'a Claim {
    let rank = |c: &&Claim| -> usize {
        preferred
            .iter()
            .position(|p| p == &c.device)
            .unwrap_or(usize::MAX)
    };
    let mut best = tied[0];
    for c in tied.iter().skip(1) {
        let (rb, rc) = (rank(&best), rank(c));
        if rc < rb || (rc == rb && c.device < best.device) {
            best = c;
        }
    }
    best
}

// --- the runtime half ------------------------------------------------------
//
// Everything above is policy. The code below exchanges claims over the
// existing fleet transport (peer list + sealed bearer tokens, M12a-1) and
// holds the ONE open round per node. Deliberately small: a round is a few
// hundred milliseconds long, and a node only ever has one wake in flight.

/// Sliding window for retaining recent incoming peer claims even when no local
/// KWS round is open (12 s covers a long utterance + ASR round-trip while
/// `COALESCE_MS = 2400 ms` still governs same-utterance clustering).
const RECENT_FOREIGN_TTL_MS: u64 = 12_000;
/// How long an RTT-derived peer wall-clock offset estimate remains valid.
const PEER_CLOCK_TTL: Duration = Duration::from_secs(300);
/// Minimum scheduling margin added to half-RTT when bounding peer clock error.
const PEER_CLOCK_MARGIN_MS: u64 = 20;
/// Conservative one-way clock error bound used when normalizing a cold-start
/// inbound claim from its `sent_at_ms` header before a prior RTT sample exists.
const COLD_ONE_WAY_ERROR_MS: u64 = 40;

#[derive(Debug, Clone, Copy)]
struct PeerClockEstimate {
    /// Estimated `peer_wall_ms - local_wall_ms`.
    offset_ms: i64,
    /// Bounded uncertainty (`rtt_ms / 2 + PEER_CLOCK_MARGIN_MS`).
    error_ms: u64,
    measured_at: Instant,
}

#[derive(Clone)]
struct ForeignEntry {
    /// Original wire `heard_ms` in the peer's wall clock (so re-normalizing
    /// when a tighter RTT estimate arrives never double-subtracts `offset_ms`).
    raw_heard_ms: i64,
    claim: Claim,
    seen: Instant,
}

pub struct Arbiter {
    fleet: Arc<FleetService>,
    state: std::sync::Mutex<ArbiterState>,
}

#[derive(Default)]
struct ArbiterState {
    /// Active arbitration rounds keyed by local `device` id (bounded to 64
    /// entries so multi-gateway Cores never clobber concurrent rooms).
    rounds: std::collections::HashMap<String, Round>,
    recent_foreign: Vec<ForeignEntry>,
    /// RTT-bounded pairwise wall-clock offsets (`peer_id` / `device` -> estimate)
    /// used to normalize peer `heard_ms` into local clock time (#76 / #171).
    peer_clocks: std::collections::HashMap<String, PeerClockEstimate>,
    /// Fresh event-driven `NearEndPresence` claims keyed by local `device` id
    /// for passive peer contention when that device did not fire local KWS.
    passive_presence: std::collections::HashMap<String, (Claim, Instant)>,
    /// Per-device last arbitration win timestamp (explicit or passive) for
    /// passive ASR resolution when KWS missed.
    last_won_at: std::collections::HashMap<String, Instant>,
}

const MAX_ARBITER_DEVICES: usize = 64;

struct Round {
    id: String,
    claim: Claim,
    started: Instant,
    foreign: Vec<Claim>,
    exchanging: bool,
}

impl Arbiter {
    /// `fleet` is built from the same store the node already uses, so peers
    /// and tokens are the same objects the console and the config push see.
    pub fn new(store: Arc<crate::store::Store>) -> Arc<Self> {
        Arc::new(Self {
            fleet: FleetService::new(store),
            state: std::sync::Mutex::new(ArbiterState::default()),
        })
    }

    pub fn peer_count(&self) -> usize {
        self.fleet.doc().nodes.len()
    }

    fn claim_id(claim: &Claim) -> String {
        format!("{}:{}", claim.device, claim.heard_ms)
    }

    fn prune_recent_locked(recent: &mut Vec<ForeignEntry>) {
        let ttl = Duration::from_millis(RECENT_FOREIGN_TTL_MS);
        recent.retain(|e| e.seen.elapsed() <= ttl);
    }

    fn should_replace_foreign(existing: &Claim, incoming: &Claim) -> bool {
        let ex_active = !existing.word.trim().is_empty();
        let in_active = !incoming.word.trim().is_empty();
        if ex_active != in_active {
            return in_active;
        }
        let ex_rms = existing
            .rms_dbfs
            .filter(|v| v.is_finite())
            .unwrap_or(f32::NEG_INFINITY);
        let in_rms = incoming
            .rms_dbfs
            .filter(|v| v.is_finite())
            .unwrap_or(f32::NEG_INFINITY);
        if (in_rms - ex_rms).abs() > f32::EPSILON {
            return in_rms > ex_rms;
        }
        existing.clock_error_ms.is_none()
            || incoming
                .clock_error_ms
                .is_some_and(|e| existing.clock_error_ms.is_none_or(|old| e < old))
    }

    fn merge_foreign_claim(foreign: &mut Vec<Claim>, incoming: Claim) {
        if let Some(existing) = foreign.iter_mut().find(|c| c.device == incoming.device) {
            if Self::should_replace_foreign(existing, &incoming) {
                *existing = incoming;
            }
        } else {
            foreign.push(incoming);
        }
    }

    fn record_recent_locked(recent: &mut Vec<ForeignEntry>, raw_heard_ms: i64, claim: Claim) {
        Self::prune_recent_locked(recent);
        if let Some(existing) = recent.iter_mut().find(|e| e.claim.device == claim.device) {
            if (claim.heard_ms - existing.claim.heard_ms).abs() > COALESCE_MS
                || Self::should_replace_foreign(&existing.claim, &claim)
            {
                *existing = ForeignEntry {
                    raw_heard_ms,
                    claim,
                    seen: Instant::now(),
                };
            }
            return;
        }
        while recent.len() >= MAX_ARBITER_DEVICES {
            let Some(oldest_idx) = recent
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.seen)
                .map(|(i, _)| i)
            else {
                break;
            };
            recent.swap_remove(oldest_idx);
        }
        recent.push(ForeignEntry {
            raw_heard_ms,
            claim,
            seen: Instant::now(),
        });
    }

    fn record_peer_clock_locked(
        peer_clocks: &mut std::collections::HashMap<String, PeerClockEstimate>,
        peer_key: &str,
        server_time_ms: i64,
        local_midpoint_ms: i64,
        rtt_ms: u64,
    ) {
        let key = peer_key.trim();
        if key.is_empty() {
            return;
        }
        peer_clocks.retain(|_, e| e.measured_at.elapsed() <= PEER_CLOCK_TTL);
        while peer_clocks.len() >= MAX_PEER_CLOCKS && !peer_clocks.contains_key(key) {
            let Some(oldest) = peer_clocks
                .iter()
                .min_by_key(|(_, e)| e.measured_at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            peer_clocks.remove(&oldest);
        }
        let est = PeerClockEstimate {
            offset_ms: server_time_ms.saturating_sub(local_midpoint_ms),
            error_ms: (rtt_ms / 2).saturating_add(PEER_CLOCK_MARGIN_MS),
            measured_at: Instant::now(),
        };
        peer_clocks.insert(key.to_string(), est);
    }

    #[cfg(test)]
    pub(crate) fn record_peer_clock_for_test(&self, key: &str, srv: i64, mid: i64, rtt: u64) {
        let mut st = crate::lock_or_recover(&self.state, "arbitration.state");
        Self::record_peer_clock_locked(&mut st.peer_clocks, key, srv, mid, rtt);
    }

    #[cfg(test)]
    pub(crate) fn peer_clock_count_for_test(&self) -> usize {
        crate::lock_or_recover(&self.state, "arbitration.state")
            .peer_clocks
            .len()
    }

    fn normalize_claim_locked(
        peer_clocks: &std::collections::HashMap<String, PeerClockEstimate>,
        raw_heard_ms: i64,
        claim: &mut Claim,
        peer_id_hint: Option<&str>,
    ) {
        claim.clock_error_ms = None;
        claim.sent_at_ms = None;
        let est = peer_clocks
            .get(&claim.device)
            .or_else(|| peer_id_hint.and_then(|id| peer_clocks.get(id)))
            .filter(|e| e.measured_at.elapsed() <= PEER_CLOCK_TTL);
        if let Some(e) = est {
            claim.heard_ms = raw_heard_ms.saturating_sub(e.offset_ms);
            claim.clock_error_ms = Some(e.error_ms);
        } else {
            claim.heard_ms = raw_heard_ms;
        }
    }

    /// Record an RTT-bounded peer wall-clock sample (`server_time_ms - local_midpoint_ms`).
    pub fn record_peer_clock(
        &self,
        peer_key: &str,
        server_time_ms: i64,
        local_midpoint_ms: i64,
        rtt_ms: u64,
    ) {
        let mut st = crate::lock_or_recover(&self.state, "arbitration.state");
        Self::record_peer_clock_locked(
            &mut st.peer_clocks,
            peer_key,
            server_time_ms,
            local_midpoint_ms,
            rtt_ms,
        );
    }

    /// Return the fresh `(offset_ms, error_ms)` estimate for `peer_key`, if any.
    pub fn peer_clock_estimate(&self, peer_key: &str) -> Option<(i64, u64)> {
        let st = crate::lock_or_recover(&self.state, "arbitration.state");
        st.peer_clocks
            .get(peer_key)
            .filter(|e| e.measured_at.elapsed() <= PEER_CLOCK_TTL)
            .map(|e| (e.offset_ms, e.error_ms))
    }

    fn prune_device_maps_locked(st: &mut ArbiterState) {
        let round_ttl = Duration::from_millis((COALESCE_MS as u64) * 2);
        st.rounds.retain(|_, r| r.started.elapsed() <= round_ttl);
        while st.rounds.len() > MAX_ARBITER_DEVICES {
            if let Some(oldest) = st
                .rounds
                .iter()
                .min_by_key(|(_, r)| r.started)
                .map(|(k, _)| k.clone())
            {
                st.rounds.remove(&oldest);
            } else {
                break;
            }
        }
        st.passive_presence
            .retain(|_, (_, seen)| seen.elapsed() <= round_ttl);
        while st.passive_presence.len() > MAX_ARBITER_DEVICES {
            if let Some(oldest) = st
                .passive_presence
                .iter()
                .min_by_key(|(_, (_, seen))| *seen)
                .map(|(k, _)| k.clone())
            {
                st.passive_presence.remove(&oldest);
            } else {
                break;
            }
        }
        let win_ttl = Duration::from_secs(60);
        st.last_won_at.retain(|_, at| at.elapsed() <= win_ttl);
        while st.last_won_at.len() > MAX_ARBITER_DEVICES {
            if let Some(oldest) = st
                .last_won_at
                .iter()
                .min_by_key(|(_, at)| **at)
                .map(|(k, _)| k.clone())
            {
                st.last_won_at.remove(&oldest);
            } else {
                break;
            }
        }
    }

    fn claim_in_household_domain(claim: &Claim) -> bool {
        match claim.household_domain {
            Some(v) => v,
            None => !crate::gateway::DeviceHub::is_mobile_profile_version(
                claim.profile_version.as_deref(),
            ),
        }
    }

    /// Collect compatible claims from sibling local devices attached to this
    /// same Core (both active rounds and fresh passive presence), so two local
    /// gateways hearing the same wake word contend cleanly instead of both winning.
    fn local_sibling_claims_locked(
        st: &ArbiterState,
        exclude_device: &str,
        heard_ms: i64,
    ) -> Vec<Claim> {
        let coalesce = Duration::from_millis(COALESCE_MS as u64);
        let mut out: Vec<Claim> = Vec::new();
        for round in st.rounds.values() {
            if round.claim.device != exclude_device
                && Self::claim_in_household_domain(&round.claim)
                && round.started.elapsed() <= coalesce
                && (round.claim.heard_ms - heard_ms).abs() <= COALESCE_MS
            {
                Self::merge_foreign_claim(&mut out, round.claim.clone());
            }
        }
        for (passive, seen) in st.passive_presence.values() {
            if passive.device != exclude_device
                && Self::claim_in_household_domain(passive)
                && seen.elapsed() <= coalesce
                && (passive.heard_ms - heard_ms).abs() <= COALESCE_MS
            {
                Self::merge_foreign_claim(&mut out, passive.clone());
            }
        }
        out
    }

    /// Open a round for this node's claim. Returns the round id.
    ///
    /// A previous round older than [`COALESCE_MS`] is discarded: it belongs to
    /// a different utterance and must not contaminate this one. Re-triggers on
    /// the same device within [`COALESCE_MS`] update the round id and claim
    /// consistently while preserving compatible peer and local-sibling claims.
    pub fn begin(&self, claim: Claim) -> String {
        let id = Self::claim_id(&claim);
        let device = claim.device.clone();
        let mut st = crate::lock_or_recover(&self.state, "arbitration.state");
        Self::prune_recent_locked(&mut st.recent_foreign);
        Self::prune_device_maps_locked(&mut st);
        let mut seeded: Vec<Claim> = st
            .recent_foreign
            .iter()
            .filter(|e| {
                e.claim.device != claim.device
                    && (e.claim.heard_ms - claim.heard_ms).abs() <= COALESCE_MS
            })
            .map(|e| e.claim.clone())
            .collect();
        for local in Self::local_sibling_claims_locked(&st, &claim.device, claim.heard_ms) {
            Self::merge_foreign_claim(&mut seeded, local);
        }
        let coalesce = Duration::from_millis(COALESCE_MS as u64);
        // Propagate this new claim into any already-open compatible sibling local rounds.
        for other in st.rounds.values_mut() {
            if other.claim.device != claim.device
                && other.started.elapsed() <= coalesce
                && (other.claim.heard_ms - claim.heard_ms).abs() <= COALESCE_MS
            {
                Self::merge_foreign_claim(&mut other.foreign, claim.clone());
            }
        }
        match st.rounds.get_mut(&device) {
            Some(r) if r.id == id => {
                r.exchanging = true;
                for s in seeded {
                    Self::merge_foreign_claim(&mut r.foreign, s);
                }
            }
            Some(r) if r.started.elapsed() <= coalesce => {
                let mut foreign: Vec<Claim> = r
                    .foreign
                    .iter()
                    .filter(|c| (c.heard_ms - claim.heard_ms).abs() <= COALESCE_MS)
                    .cloned()
                    .collect();
                for s in seeded {
                    Self::merge_foreign_claim(&mut foreign, s);
                }
                *r = Round {
                    id: id.clone(),
                    claim,
                    started: Instant::now(),
                    foreign,
                    exchanging: true,
                };
            }
            _ => {
                st.rounds.insert(
                    device,
                    Round {
                        id: id.clone(),
                        claim,
                        started: Instant::now(),
                        foreign: seeded,
                        exchanging: true,
                    },
                );
            }
        }
        Self::prune_device_maps_locked(&mut st);
        id
    }

    /// Record a fresh event-driven `NearEndPresence` claim so this node can
    /// enter peer contention passively when queried by a peer even without KWS.
    /// Within the same `COALESCE_MS` utterance window, preserves the utterance's
    /// vocal peak `rms_dbfs` and `snr_db` WITHOUT ratcheting its original
    /// `heard_ms` or liveness timestamp forward — so a stale peak expires
    /// cleanly after `COALESCE_MS` instead of persisting indefinitely on
    /// quieter follow-up frames.
    pub fn record_passive_presence(&self, mut claim: Claim) {
        if !Self::claim_in_household_domain(&claim) {
            return;
        }
        let device = claim.device.clone();
        let coalesce = Duration::from_millis(COALESCE_MS as u64);
        let mut st = crate::lock_or_recover(&self.state, "arbitration.state");
        if let Some((prev, prev_seen)) = st.passive_presence.get_mut(&device) {
            if prev_seen.elapsed() <= coalesce
                && (claim.heard_ms - prev.heard_ms).abs() <= COALESCE_MS
            {
                if let (Some(p_rms), Some(c_rms)) = (prev.rms_dbfs, claim.rms_dbfs) {
                    if p_rms >= c_rms {
                        // Retain the earlier peak AND its original timestamp/Instant
                        // (no ratchet on equal or quieter follow-up frames), while
                        // preserving sticky clipping; propagate to compatible open sibling rounds.
                        prev.clipped |= claim.clipped;
                        let retained = prev.clone();
                        for other in st.rounds.values_mut() {
                            if other.claim.device != retained.device
                                && other.started.elapsed() <= coalesce
                                && (other.claim.heard_ms - retained.heard_ms).abs() <= COALESCE_MS
                            {
                                Self::merge_foreign_claim(&mut other.foreign, retained.clone());
                            }
                        }
                        Self::prune_device_maps_locked(&mut st);
                        return;
                    }
                    // New strictly louder peak within the same window: preserve
                    // sticky clipping flag so a clipped peak cannot be cleared.
                    claim.clipped |= prev.clipped;
                }
            }
        }
        for other in st.rounds.values_mut() {
            if other.claim.device != claim.device
                && other.started.elapsed() <= coalesce
                && (other.claim.heard_ms - claim.heard_ms).abs() <= COALESCE_MS
            {
                Self::merge_foreign_claim(&mut other.foreign, claim.clone());
            }
        }
        st.passive_presence.insert(device, (claim, Instant::now()));
        Self::prune_device_maps_locked(&mut st);
    }

    /// Refresh the liveness timestamp of an existing `passive_presence` for
    /// `device` when its speech segment closes and enters asynchronous ASR
    /// recognition, so a multi-second utterance + ASR round-trip does not
    /// expire right before `admit_asr_wake` runs.
    pub fn refresh_passive_presence(&self, device: &str) {
        let mut st = crate::lock_or_recover(&self.state, "arbitration.state");
        if let Some((_, seen)) = st.passive_presence.get_mut(device) {
            if seen.elapsed() <= Duration::from_millis((COALESCE_MS as u64) * 2) {
                *seen = Instant::now();
            }
        }
    }

    /// Return this node's fresh passive `NearEndPresence` claim for `device`
    /// if it was recorded within `COALESCE_MS`.
    pub fn passive_presence_for(&self, device: &str) -> Option<Claim> {
        let st = crate::lock_or_recover(&self.state, "arbitration.state");
        st.passive_presence
            .get(device)
            .filter(|(_, seen)| seen.elapsed() <= Duration::from_millis(COALESCE_MS as u64))
            .map(|(c, _)| c.clone())
    }

    pub fn clear_passive_presence(&self, device: &str) {
        let mut st = crate::lock_or_recover(&self.state, "arbitration.state");
        st.passive_presence.remove(device);
    }

    /// Record that `device` won arbitration (so passive ASR resolution can
    /// transcribe its segment even if `proactive_asr_wake` is off).
    pub fn record_win(&self, device: &str) {
        let mut st = crate::lock_or_recover(&self.state, "arbitration.state");
        st.last_won_at.insert(device.to_string(), Instant::now());
        Self::prune_device_maps_locked(&mut st);
    }

    pub fn won_recently(&self, device: &str, within: Duration) -> bool {
        let st = crate::lock_or_recover(&self.state, "arbitration.state");
        st.last_won_at
            .get(device)
            .is_some_and(|at| at.elapsed() <= within)
    }

    /// Synchronously revoke `last_won_at` when `device` loses arbitration
    /// (`#116` / `ARB-09`), so stale recent-win eligibility cannot admit
    /// subsequent passive ASR segments.
    pub fn clear_win(&self, device: &str) {
        let mut st = crate::lock_or_recover(&self.state, "arbitration.state");
        st.last_won_at.remove(device);
    }

    /// A peer's claim arrived. Always retains it in the sliding window
    /// (`RECENT_FOREIGN_TTL_MS` = 12 s), records it in all matching open rounds when it
    /// belongs to the same phrase, and returns this node's strongest own claim
    /// (or fresh passive `NearEndPresence` claim) so the peer learns it from
    /// the same round trip.
    pub fn inbound(&self, mut claim: Claim) -> Value {
        let server_time_ms = crate::id::now_ms();
        if !Self::claim_in_household_domain(&claim) {
            return json!({
                "state": "no_round",
                "claim": Value::Null,
                "server_time_ms": server_time_ms,
            });
        }
        let raw_heard_ms = claim.heard_ms;
        let sent_at_ms = claim.sent_at_ms.take();
        let mut st = crate::lock_or_recover(&self.state, "arbitration.state");
        Self::normalize_claim_locked(&st.peer_clocks, raw_heard_ms, &mut claim, None);
        if claim.clock_error_ms.is_none() {
            if let Some(sent_ms) = sent_at_ms {
                let cold_offset = sent_ms
                    .saturating_sub(server_time_ms as i64)
                    .clamp(-MAX_COLD_CLOCK_OFFSET_MS, MAX_COLD_CLOCK_OFFSET_MS);
                claim.heard_ms = raw_heard_ms.saturating_sub(cold_offset);
                claim.clock_error_ms = Some(COLD_ONE_WAY_ERROR_MS);
            }
        }
        Self::record_recent_locked(&mut st.recent_foreign, raw_heard_ms, claim.clone());
        Self::prune_device_maps_locked(&mut st);

        let mut matched_claims: Vec<Claim> = Vec::new();
        for round in st.rounds.values_mut() {
            if round.claim.device != claim.device
                && Self::claim_in_household_domain(&round.claim)
                && (claim.heard_ms - round.claim.heard_ms).abs() <= COALESCE_MS
            {
                Self::merge_foreign_claim(&mut round.foreign, claim.clone());
                matched_claims.push(round.claim.clone());
            }
        }

        // Evaluate every fresh local passive presence (including when another
        // sibling local device has an active round) against ALL competitors:
        // recent foreign peers, active local rounds, AND sibling passives.
        let fresh_passives: Vec<Claim> = st
            .passive_presence
            .values()
            .filter(|(p, seen)| {
                p.device != claim.device
                    && Self::claim_in_household_domain(p)
                    && !matched_claims.iter().any(|m| m.device == p.device)
                    && seen.elapsed() <= Duration::from_millis(COALESCE_MS as u64)
                    && (p.heard_ms - claim.heard_ms).abs() <= COALESCE_MS
            })
            .map(|(p, _)| p.clone())
            .collect();
        if !fresh_passives.is_empty() {
            let recent_foreign: Vec<Claim> =
                st.recent_foreign.iter().map(|e| e.claim.clone()).collect();
            for passive in &fresh_passives {
                let mut all = vec![passive.clone()];
                for foreign in &recent_foreign {
                    if foreign.device != passive.device
                        && (foreign.heard_ms - passive.heard_ms).abs() <= COALESCE_MS
                    {
                        Self::merge_foreign_claim(&mut all, foreign.clone());
                    }
                }
                for active in &matched_claims {
                    if active.device != passive.device
                        && (active.heard_ms - passive.heard_ms).abs() <= COALESCE_MS
                    {
                        Self::merge_foreign_claim(&mut all, active.clone());
                    }
                }
                for sibling in &fresh_passives {
                    if sibling.device != passive.device
                        && (sibling.heard_ms - passive.heard_ms).abs() <= COALESCE_MS
                    {
                        Self::merge_foreign_claim(&mut all, sibling.clone());
                    }
                }
                if let Some(dec) = decide_around(passive, &all, &[]) {
                    if dec.winner.device == passive.device {
                        st.last_won_at
                            .insert(passive.device.clone(), Instant::now());
                    } else {
                        st.last_won_at.remove(&passive.device);
                    }
                }
            }
        }

        if !matched_claims.is_empty() || !fresh_passives.is_empty() {
            let mut candidates: Vec<Claim> =
                Vec::with_capacity(matched_claims.len() + fresh_passives.len());
            candidates.extend(matched_claims.iter().cloned());
            candidates.extend(fresh_passives.iter().cloned());
            let best = decide(&candidates, &[])
                .map(|d| d.winner)
                .unwrap_or_else(|| candidates.remove(0));
            let state = if matched_claims.iter().any(|c| c.device == best.device) {
                "collected"
            } else {
                "passive_presence"
            };
            return json!({
                "state": state,
                "claim": best,
                "server_time_ms": server_time_ms,
            });
        }

        if !st.rounds.is_empty() {
            // Only claims about THIS utterance are collected — and for a
            // different one we hand back NOTHING.
            return json!({
                "state": "other_utterance",
                "claim": Value::Null,
                "server_time_ms": server_time_ms,
            });
        }
        // No wake in flight and no fresh passive presence: answer with
        // "nothing of mine to compare" so the peer's round does not wait.
        json!({
            "state": "no_round",
            "claim": Value::Null,
            "server_time_ms": server_time_ms,
        })
    }

    /// Whether an initial `WINDOW_MS` exchange is currently in-flight for `device`.
    pub fn is_exchanging(&self, device: &str) -> bool {
        let st = crate::lock_or_recover(&self.state, "arbitration.state");
        st.rounds.get(device).is_some_and(|r| {
            r.exchanging && r.started.elapsed() <= Duration::from_millis(WINDOW_MS + 50)
        })
    }

    /// Recent incoming peer claims within `RECENT_FOREIGN_TTL_MS` (12 s) and
    /// active local-sibling claims.
    pub fn recent_foreign_claims(&self, exclude_device: &str) -> Vec<Claim> {
        let mut st = crate::lock_or_recover(&self.state, "arbitration.state");
        Self::prune_recent_locked(&mut st.recent_foreign);
        Self::prune_device_maps_locked(&mut st);
        let mut out: Vec<Claim> = st
            .recent_foreign
            .iter()
            .filter(|e| e.claim.device != exclude_device)
            .map(|e| e.claim.clone())
            .collect();
        let now_ms = crate::id::now_ms() as i64;
        for c in Self::local_sibling_claims_locked(&st, exclude_device, now_ms) {
            Self::merge_foreign_claim(&mut out, c);
        }
        out
    }

    /// Publish our claim to every peer and wait `window` for theirs.
    ///
    /// Returns every claim of this utterance known to this node (ours first),
    /// plus how many peers were reachable. The caller decides; this never
    /// blocks anything but its own await.
    pub async fn exchange(&self, id: &str, window: Duration) -> (Vec<Claim>, usize, usize) {
        let claim = {
            let st = crate::lock_or_recover(&self.state, "arbitration.state");
            match st.rounds.values().find(|r| r.id == id) {
                Some(r) => r.claim.clone(),
                None => return (Vec::new(), 0, self.peer_count()),
            }
        };
        let peers = self.peer_count();
        let body = serde_json::to_value(&claim).unwrap_or(Value::Null);
        let deadline = Instant::now() + window;
        // One budget for the whole exchange, not one per peer: the requests
        // run concurrently and each is capped below the exchange window, so
        // higher-RTT peers (e.g. Wi-Fi Android gateways at ~200 ms) still land
        // inside the window without letting total wait grow with the fleet.
        let per_request = window.min(Duration::from_millis(280));
        let (answers, replies) = self.fleet.wake_claim(&body, per_request).await;
        // Peers answer with their own claim; inbound POSTs from peers that
        // broadcast first arrive through `inbound`. Both are the same
        // evidence, so they merge into one set (deduplicated by device).
        {
            let mut st = crate::lock_or_recover(&self.state, "arbitration.state");
            let mut parsed_claims: Vec<(i64, Claim)> = Vec::new();
            for reply in replies {
                if let Some(server_time_ms) = reply.server_time_ms {
                    Self::record_peer_clock_locked(
                        &mut st.peer_clocks,
                        &reply.peer_id,
                        server_time_ms,
                        reply.local_midpoint_ms,
                        reply.rtt_ms,
                    );
                }
                if let Some(v) = reply.claim {
                    if let Ok(mut c) = serde_json::from_value::<Claim>(v) {
                        // A legacy peer (pre-v0.5.1) replying with `state: "passive_presence"`
                        // does not attest `passive_wake_capable: Some(true)` and may have
                        // `proactive_asr_wake = false`; mark it non-wake-capable so it
                        // cannot veto an active KWS wake into dual silence in mixed-version
                        // fleets.
                        if reply.state.as_deref() == Some("passive_presence")
                            && c.word.trim().is_empty()
                            && c.passive_wake_capable.is_none()
                        {
                            c.passive_wake_capable = Some(false);
                        }
                        let raw_heard_ms = c.heard_ms;
                        if let Some(server_time_ms) = reply.server_time_ms {
                            Self::record_peer_clock_locked(
                                &mut st.peer_clocks,
                                &c.device,
                                server_time_ms,
                                reply.local_midpoint_ms,
                                reply.rtt_ms,
                            );
                        }
                        Self::normalize_claim_locked(
                            &st.peer_clocks,
                            raw_heard_ms,
                            &mut c,
                            Some(&reply.peer_id),
                        );
                        parsed_claims.push((raw_heard_ms, c));
                    }
                }
            }
            for (raw_heard_ms, c) in parsed_claims {
                Self::record_recent_locked(&mut st.recent_foreign, raw_heard_ms, c);
            }
            // Retroactively re-normalize buffered foreign claims from `raw_heard_ms`
            // whenever a fresher RTT estimate is now available, then promote any
            // compatible claims into the active round.
            Self::prune_recent_locked(&mut st.recent_foreign);
            let peer_clocks_snapshot = st.peer_clocks.clone();
            for entry in &mut st.recent_foreign {
                if peer_clocks_snapshot
                    .get(&entry.claim.device)
                    .is_some_and(|e| e.measured_at.elapsed() <= PEER_CLOCK_TTL)
                {
                    Self::normalize_claim_locked(
                        &peer_clocks_snapshot,
                        entry.raw_heard_ms,
                        &mut entry.claim,
                        None,
                    );
                }
            }
            let recent_claims: Vec<Claim> =
                st.recent_foreign.iter().map(|e| e.claim.clone()).collect();
            if let Some(r) = st.rounds.values_mut().find(|r| r.id == id) {
                for c in recent_claims {
                    if c.device == r.claim.device
                        || (c.heard_ms - r.claim.heard_ms).abs() > COALESCE_MS
                    {
                        continue;
                    }
                    Self::merge_foreign_claim(&mut r.foreign, c);
                }
            }
        }
        // Give the reverse broadcast the rest of the window to land.
        let remaining = deadline.saturating_duration_since(Instant::now());
        if !remaining.is_zero() {
            tokio::time::sleep(remaining).await;
        }
        let (claims, answered) = {
            let mut st = crate::lock_or_recover(&self.state, "arbitration.state");
            Self::prune_recent_locked(&mut st.recent_foreign);
            let recent_claims: Vec<Claim> =
                st.recent_foreign.iter().map(|e| e.claim.clone()).collect();
            let target_info = st
                .rounds
                .values()
                .find(|r| r.id == id)
                .map(|r| (r.claim.device.clone(), r.claim.heard_ms));
            let local_siblings = match target_info {
                Some((ref dev, heard_ms)) => Self::local_sibling_claims_locked(&st, dev, heard_ms),
                None => Vec::new(),
            };
            let mut all = Vec::new();
            if let Some(r) = st.rounds.values_mut().find(|r| r.id == id) {
                for c in recent_claims.into_iter().chain(local_siblings) {
                    if c.device != r.claim.device
                        && (c.heard_ms - r.claim.heard_ms).abs() <= COALESCE_MS
                    {
                        Self::merge_foreign_claim(&mut r.foreign, c);
                    }
                }
                r.exchanging = false;
                all.push(r.claim.clone());
                for c in &r.foreign {
                    if !all.iter().any(|a| a.device == c.device) {
                        all.push(c.clone());
                    }
                }
            }
            (all, answers)
        };
        // ARB-03: when multiple foreign peers returned claims (e.g. two passive
        // nodes both stronger than this active node) and a foreign peer won,
        // propagate the winning peer's claim once so runner-up passive peers
        // record it in `recent_foreign` and revoke their provisional `last_won_at`.
        if claims.len() > 2 {
            if let Some(dec) = decide_around(&claim, &claims, &[]) {
                if dec.winner.device != claim.device {
                    if let Ok(winner_body) = serde_json::to_value(&dec.winner) {
                        let _ = self.fleet.wake_claim(&winner_body, per_request).await;
                    }
                }
            }
        }
        (claims, answered, peers)
    }

    /// The claims that have arrived since the decision, for the late check.
    /// Does not close the round.
    pub fn claims_so_far(&self, id: &str) -> Vec<Claim> {
        let st = crate::lock_or_recover(&self.state, "arbitration.state");
        match st.rounds.values().find(|r| r.id == id) {
            Some(r) => {
                let mut all = vec![r.claim.clone()];
                for c in &r.foreign {
                    if !all.iter().any(|a| a.device == c.device) {
                        all.push(c.clone());
                    }
                }
                for c in Self::local_sibling_claims_locked(&st, &r.claim.device, r.claim.heard_ms) {
                    if !all.iter().any(|a| a.device == c.device) {
                        all.push(c);
                    }
                }
                all
            }
            None => Vec::new(),
        }
    }

    /// Close the round. Idempotent; a late `inbound` after this simply finds
    /// no round and answers honestly.
    pub fn finish(&self, id: &str) {
        let mut st = crate::lock_or_recover(&self.state, "arbitration.state");
        st.rounds.retain(|_, r| r.id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(device: &str, heard: i64, rms: Option<f32>) -> Claim {
        Claim::new(device, heard, rms).with_calibrated(true)
    }

    /// The rule the user chose (2026-11-15): within one utterance the LOUDER
    /// room wins, even when its model reported it later — arrival time is
    /// dominated by per-device detection latency (measured 1.3–1.4 s spread),
    /// level is not.
    #[test]
    fn the_louder_claim_wins_even_when_it_arrived_later() {
        let claims = [
            c("dot2-e", 1000, Some(-30.0)),
            c("dot2-d", 1300, Some(-10.0)),
        ];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(
            d.winner.device, "dot2-d",
            "20 dB louder beats 300 ms earlier"
        );
        assert_eq!(d.why, Why::Louder);
        assert_eq!(
            d.margin_ms,
            Some(-300),
            "negative = the winner arrived later"
        );
        assert!(d.margin_db.unwrap() >= 19.0);
    }

    /// The measured case that decided the rule (dot2 2026-11-15 22:06):
    /// 儿童房 d −25.3 dBFS at +1.40 s, 书房 b −28.6 at +1.31 s, 主卧 c −32.2
    /// at +0.0 s. The person was next to d; time-first picked b, the room next
    /// door. Loudness-first picks d.
    #[test]
    fn the_loudest_room_wins_on_the_measured_2026_11_15_case() {
        let claims = [
            c("dot2-c", 0, Some(-32.2)),
            c("dot2-b", 1310, Some(-28.6)),
            c("dot2-d", 1400, Some(-25.3)),
        ];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-d");
        assert_eq!(d.why, Why::Louder);
        assert_eq!(d.considered, 3);
    }

    /// What is NOT overturned by loudness: two rooms 1.5 dB apart (the real
    /// 23:38:51 pair, −18.6 vs −17.1). Within LOUDER_DB the acoustics did not
    /// separate them, so arrival time keeps it.
    #[test]
    fn a_level_difference_within_the_margin_does_not_overturn_time() {
        let claims = [
            c("dot2-b", 1000, Some(-18.6)),
            c("dot2-d", 1065, Some(-17.1)),
        ];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-b");
        assert_eq!(d.why, Why::First);
    }

    /// LIVE 2026-11-16 (desk test): dot2-e (客厅, −39.5 dBFS) was the EARLIEST
    /// claim by 91 ms and took the whole utterance, although dot2-d
    /// (儿童房, −30.5) and dot2-b (书房, −32.8) were 9 and 6.7 dB louder. The
    /// loudest two were only 2.3 dB apart, so the level could not separate
    /// them and the old fallback ("earliest") handed the answer to a room that
    /// was demonstrably NOT where the person spoke. Time is noise here
    /// (measured 1.3–1.4 s of spread); it may only order the claims that are
    /// still plausible rooms.
    #[test]
    fn the_quietest_claim_cannot_win_the_whole_utterance() {
        let claims = [
            c("dot2-e", 1000, Some(-39.5)),
            c("dot2-b", 1091, Some(-32.8)),
            c("dot2-d", 1753, Some(-30.5)),
        ];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(
            d.winner.device, "dot2-b",
            "earliest claim still within 3 dB of the top"
        );
        assert_eq!(d.why, Why::First);
        assert_ne!(
            d.winner.device, "dot2-e",
            "9 dB down must never win on time"
        );
    }

    #[test]
    fn a_simultaneous_but_much_louder_claim_wins() {
        // 40 ms apart (inside TIE_MS), 20 dB louder: the room with the person.
        let claims = [
            c("dot2-e", 1000, Some(-40.0)),
            c("dot2-c", 1040, Some(-20.0)),
        ];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-c");
        assert_eq!(d.why, Why::Louder);
        // Negative = the winner arrived LATER (it won on level, not on time).
        assert_eq!(d.margin_ms, Some(-40));
        assert!(d.margin_db.unwrap() >= 19.0);
    }

    #[test]
    fn a_louder_claim_inside_the_tie_window_must_clear_the_margin() {
        // Louder by 2 dB only: not enough evidence to overturn "first".
        let claims = [
            c("dot2-e", 1000, Some(-40.0)),
            c("dot2-c", 1120, Some(-38.0)),
        ];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-e");
        assert_eq!(d.why, Why::First);
        assert_eq!(d.margin_ms, Some(120));
    }

    #[test]
    fn identical_claims_fall_back_to_the_fixed_order_and_say_so() {
        let claims = [
            c("dot2-e", 1000, Some(-30.0)),
            c("dot2-c", 1000, Some(-30.0)),
        ];
        let order = vec!["dot2-c".to_string(), "dot2-e".to_string()];
        let d = decide(&claims, &order).unwrap();
        assert_eq!(d.winner.device, "dot2-c", "preferred order decides");
        assert_eq!(d.why, Why::TieBreak);
        // Same inputs in a different array order: same winner (it is a pure
        // function of the claims, not of arrival order).
        let mut reversed = claims.clone();
        reversed.reverse();
        assert_eq!(decide(&reversed, &order).unwrap().winner.device, "dot2-c");
        // No preferred order: lexicographic, still deterministic.
        assert_eq!(decide(&claims, &[]).unwrap().winner.device, "dot2-c");
    }

    #[test]
    fn claims_seconds_apart_are_different_utterances() {
        // Two people in two rooms, 3 s apart (> COALESCE_MS): neither may suppress the other.
        let a = decide(
            &[
                c("dot2-e", 1000, Some(-30.0)),
                c("dot2-d", 4000, Some(-30.0)),
            ],
            &[],
        )
        .unwrap();
        assert_eq!(a.winner.device, "dot2-e");
        assert_eq!(a.considered, 1, "the later utterance is not a competitor");
        let b = decide(&[c("dot2-d", 4000, Some(-30.0))], &[]).unwrap();
        assert_eq!(b.winner.device, "dot2-d");
        assert_eq!(b.why, Why::Solo);
    }

    #[test]
    fn a_claim_without_a_level_never_wins_on_loudness() {
        // When any peer lacks `rms_dbfs`, loudness cannot be compared across
        // peers: do NOT blindly award `Why::Louder`, fall back to arrival time
        // and record `Why::IncompleteFallback`.
        let claims = [c("dot2-e", 1000, None), c("dot2-c", 1010, Some(-20.0))];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-e");
        assert_eq!(d.why, Why::IncompleteFallback);
        // And the reverse: a leader with a level, a follower without one.
        let claims = [c("dot2-e", 1000, Some(-50.0)), c("dot2-c", 1010, None)];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-e");
        assert_eq!(d.why, Why::IncompleteFallback);
        // No levels anywhere: arrival time decides with `IncompleteFallback`,
        // and a true tie falls to the fixed order (`TieBreak`).
        let claims = [c("dot2-e", 1000, None), c("dot2-c", 1600, None)];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-e");
        assert_eq!(d.why, Why::IncompleteFallback);
        let claims = [c("dot2-e", 1000, None), c("dot2-c", 1000, None)];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-c");
        assert_eq!(d.why, Why::TieBreak);
    }

    #[test]
    fn clipped_degraded_low_snr_and_profile_mismatch_are_excluded_from_loudness() {
        // Clipped peer cannot win on loudness even if it is much louder.
        let claims = [
            c("dot2-e", 1000, Some(-12.0)).with_clipped(true),
            c("dot2-c", 1050, Some(-28.0)),
        ];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-e");
        assert_eq!(d.why, Why::IncompleteFallback);

        // With 3 peers where 1 is clipped, the remaining 2 clean peers still
        // compare loudness, and the clipped peer cannot win on loudness.
        let claims = [
            c("dot2-a", 1000, Some(-8.0)).with_clipped(true),
            c("dot2-b", 1020, Some(-30.0)),
            c("dot2-c", 1030, Some(-20.0)),
        ];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-c");
        assert_eq!(d.why, Why::Louder);

        // Degraded echo_health cannot win on loudness.
        let claims = [
            c("dot2-e", 1000, Some(-15.0)).with_echo_health(Some("degraded".into())),
            c("dot2-c", 1050, Some(-25.0)).with_echo_health(Some("healthy".into())),
        ];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-e");
        assert_eq!(d.why, Why::IncompleteFallback);

        // Low SNR (< MIN_SNR_DB) cannot win on loudness.
        let claims = [
            c("dot2-e", 1000, Some(-18.0)).with_snr_db(Some(3.0)),
            c("dot2-c", 1050, Some(-28.0)).with_snr_db(Some(12.0)),
        ];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-e");
        assert_eq!(d.why, Why::IncompleteFallback);

        // Mismatched profile_version with an uncalibrated peer falls back to IncompleteFallback.
        let claims = [
            c("dot2-e", 1000, Some(-35.0)).with_profile_version(Some("v1".into())),
            c("dot2-c", 1050, Some(-18.0))
                .with_profile_version(Some("v2".into()))
                .with_calibrated(false),
        ];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-e");
        assert_eq!(d.why, Why::IncompleteFallback);

        // When all peers across different profiles are calibrated, loudness still decides.
        let claims = [
            c("dot2-d", 1250, Some(-32.55))
                .with_snr_db(Some(27.68))
                .with_profile_version(Some("dot2-array-postaec-v1".into()))
                .with_calibrated(true),
            c("r1-study", 1000, Some(-39.82))
                .with_snr_db(Some(26.62))
                .with_profile_version(Some("android-v2".into()))
                .with_calibrated(true),
        ];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-d");
        assert_eq!(d.why, Why::Louder);
    }

    #[test]
    fn five_speakers_one_answer() {
        // The acceptance case: one phrase, five claims, one winner.
        let claims = [
            c("dot2a", 1000, Some(-52.0)),
            c("dot2-e", 1000, Some(-28.0)),
            c("dot2-d", 1005, Some(-47.0)),
            c("dot2-c", 1010, Some(-55.0)),
            c("dot2-b", 1020, Some(-49.0)),
        ];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-e", "the room the person is in");
        assert_eq!(d.why, Why::Louder);
        assert_eq!(d.considered, 5);
        // Only one winner, by construction.
        let winners = claims
            .iter()
            .filter(|x| decide(&claims, &[]).unwrap().winner.device == x.device)
            .count();
        assert_eq!(winners, 1);
    }

    #[test]
    fn no_claims_no_decision() {
        assert!(decide(&[], &[]).is_none());
    }

    #[test]
    fn three_node_edge_window_produces_symmetric_unique_winner() {
        // A at 0 (-30 dB), B at 1500 (-25 dB), C at 3000 (-20 dB) with COALESCE_MS = 2400.
        // Previously, B's `decide_around` re-filtered around `first_ms = 0`, dropping C
        // and letting BOTH B and C win. Without redundant re-filtering, C is the unique winner.
        let a = c("dot2-a", 0, Some(-30.0));
        let b = c("dot2-b", 1500, Some(-25.0));
        let c_claim = c("dot2-c", 3000, Some(-20.0));
        let all = [a.clone(), b.clone(), c_claim.clone()];

        let da = decide_around(&a, &all, &[]).unwrap();
        let db = decide_around(&b, &all, &[]).unwrap();
        let dc = decide_around(&c_claim, &all, &[]).unwrap();

        assert_ne!(da.winner.device, "dot2-a");
        assert_eq!(db.winner.device, "dot2-c");
        assert_eq!(dc.winner.device, "dot2-c");

        let winners = [(&a, da), (&b, db), (&c_claim, dc)]
            .into_iter()
            .filter(|(local, d)| d.winner.device == local.device)
            .count();
        assert_eq!(winners, 1, "exactly one speaker may win");
    }

    #[test]
    fn arbiter_inbound_retains_sliding_window_and_begin_retrigger_updates_id() {
        let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
        let arbiter = Arbiter::new(store);

        // No open round: inbound returns no_round, yet retains peer claim in sliding window.
        let peer = c("dot2-e", 10_000, Some(-20.0));
        let resp = arbiter.inbound(peer.clone());
        assert_eq!(resp["state"], "no_round");
        assert_eq!(arbiter.recent_foreign_claims("dot2-d").len(), 1);

        // Re-trigger on the same device within COALESCE_MS updates the round id consistently,
        // and `begin` seeds the compatible fresh foreign claim (`dot2-e`) into the round.
        let id1 = arbiter.begin(c("dot2-d", 10_100, Some(-30.0)));
        assert_eq!(arbiter.claims_so_far(&id1).len(), 2);
        let id2 = arbiter.begin(c("dot2-d", 10_300, Some(-28.0)));
        assert_ne!(id1, id2);
        assert_eq!(arbiter.claims_so_far(&id2).len(), 2);
        assert!(arbiter.claims_so_far(&id1).is_empty());
        arbiter.finish(&id2);
    }

    #[test]
    fn uncalibrated_loudness_win_reports_louder_uncalibrated() {
        // Both uncalibrated: loudness still decides, but `why` is `louder_uncalibrated`.
        let claims = [
            Claim::new("dot2-e", 1000, Some(-32.0)),
            Claim::new("dot2-d", 1300, Some(-20.0)),
        ];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-d");
        assert_eq!(d.why, Why::LouderUncalibrated);

        // Winner calibrated, peer uncalibrated: still `louder_uncalibrated`.
        let mixed = [
            Claim::new("dot2-e", 1000, Some(-32.0)),
            Claim::new("dot2-d", 1300, Some(-20.0)).with_calibrated(true),
        ];
        let d2 = decide(&mixed, &[]).unwrap();
        assert_eq!(d2.winner.device, "dot2-d");
        assert_eq!(d2.why, Why::LouderUncalibrated);
    }

    #[test]
    fn below_loudness_floor_falls_back_to_arrival_time() {
        // Single measured claim at -60.0 dBFS (< -50.0 floor) vs earlier unmeasured claim:
        // loudness is NOT sufficient evidence, so earlier arrival wins as `Why::First`.
        let claims = [c("dot2-e", 1000, None), c("dot2-d", 1010, Some(-60.0))];
        let d = decide(&claims, &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-e");
        assert_eq!(d.why, Why::IncompleteFallback);

        // Two measured claims both below -50.0 dBFS (-55.0 vs -59.0):
        // loudness does NOT overturn arrival time and `tier` does not exclude -59.0.
        let quiet_pair = [
            c("dot2-e", 1000, Some(-59.0)),
            c("dot2-d", 1050, Some(-55.0)),
        ];
        let d2 = decide(&quiet_pair, &[]).unwrap();
        assert_eq!(d2.winner.device, "dot2-e");
        assert_eq!(d2.why, Why::First);
    }

    #[test]
    fn idle_unknown_echo_health_is_comparable_and_kws_beats_passive_asr_on_fallback_171() {
        // Exact #171 field trace: dot2-d (-18.2 dBFS, healthy, KWS "你好小智")
        // arrived 544 ms after dot2-c (-38.2 dBFS, echo_health="unknown", word="").
        let mut dot2_d = Claim::new("dot2-d", 1544, Some(-18.2))
            .with_snr_db(Some(19.9))
            .with_echo_health(Some("healthy".into()))
            .with_word("你好小智");
        dot2_d.calibrated = false;
        let mut dot2_c = Claim::new("dot2-c", 1000, Some(-38.2))
            .with_snr_db(Some(17.4))
            .with_echo_health(Some("unknown".into()));
        dot2_c.calibrated = false;

        let d = decide(&[dot2_c.clone(), dot2_d.clone()], &[]).unwrap();
        assert_eq!(
            d.winner.device, "dot2-d",
            "20 dB louder KWS claim must beat idle unknown peer"
        );
        assert_eq!(d.why, Why::LouderUncalibrated);

        // Even when the passive/ASR peer lacks RMS completely (forcing IncompleteFallback),
        // a spotted KWS claim (`word != ""`) must beat a passive claim (`word == ""`).
        let no_rms_passive =
            Claim::new("dot2-c", 1000, None).with_echo_health(Some("unknown".into()));
        let d_fb = decide(&[no_rms_passive, dot2_d], &[]).unwrap();
        assert_eq!(
            d_fb.winner.device, "dot2-d",
            "KWS claim must beat passive claim on IncompleteFallback"
        );
        assert_eq!(d_fb.why, Why::IncompleteFallback);
    }
}

#[cfg(test)]
mod stale_claim_tests {
    use super::*;

    fn c(device: &str, heard: i64, rms: Option<f32>) -> Claim {
        Claim::new(device, heard, rms).with_calibrated(true)
    }

    /// Live defect, dot2-b 2026-11-15 23:38: at its own wake the node was
    /// handed a peer claim from FOUR SECONDS earlier, the coalesce filter then
    /// dropped the node's own claim as "too late", and it lost to a phrase it
    /// never heard — three times in a row, so the study stayed silent.
    #[test]
    fn an_older_utterances_claim_cannot_steal_this_one() {
        let local = c("dot2-b", 51_065, Some(-18.6));
        let stale = c("dot2-d", 47_701, Some(-37.6));
        let d = decide_around(&local, &[local.clone(), stale.clone()], &[]).unwrap();
        assert_eq!(
            d.winner.device, "dot2-b",
            "the local utterance is what is contested"
        );
        assert_eq!(d.why, Why::Solo);
        assert_eq!(d.considered, 1);
        // The plain set-based call is what used to run: it picks the stale one.
        assert_eq!(
            decide(&[local, stale], &[]).unwrap().winner.device,
            "dot2-d"
        );
    }

    #[test]
    fn the_anchor_keeps_genuine_simultaneous_claims() {
        let local = c("dot2-b", 51_065, Some(-18.6));
        let peer = c("dot2-d", 51_130, Some(-17.1));
        let d = decide_around(&local, &[local.clone(), peer], &[]).unwrap();
        assert_eq!(
            d.winner.device, "dot2-b",
            "1.5 dB is not enough to overturn time"
        );
        assert_eq!(
            d.why,
            Why::First,
            "earliest keeps it when loudness cannot overturn"
        );
        assert_eq!(d.margin_ms, Some(65));
        assert_eq!(d.considered, 2);
    }

    #[test]
    fn sticky_active_room_receives_continuity_bonus_over_hallway() {
        // Living room has an active voice window (session_sticky = true) and
        // is -32.0 dBFS; hallway is -30.0 dBFS. With +4.0 dB sticky bonus,
        // living room's effective level (-28.0) beats hallway (-30.0) by 2 dB?
        // Wait: -28.0 - (-30.0) = 2.0 < LOUDER_DB (3.0), so sticky tiering
        // still prefers the sticky claim in tiebreak/tiering, and at -29.0 vs
        // -30.0 (-25.0 vs -30.0 = 5.0 >= 3.0) it wins outright with SessionSticky!
        let living = c("dot2-a", 10_000, Some(-29.0)).with_session_sticky(true);
        let hallway = c("dot2-b", 9_950, Some(-30.0));
        let d = decide_around(&living, &[living.clone(), hallway], &[]).unwrap();
        assert_eq!(d.winner.device, "dot2-a");
        assert_eq!(d.why, Why::SessionSticky);

        // If user physically walked into the hallway (-18.0 dBFS vs -32.0 dBFS),
        // hallway still wins because 14 dB overwhelms the 4 dB sticky bonus.
        let living_far = c("dot2-a", 10_000, Some(-32.0)).with_session_sticky(true);
        let hallway_near = c("dot2-b", 10_020, Some(-18.0));
        let d2 = decide_around(&living_far.clone(), &[living_far, hallway_near], &[]).unwrap();
        assert_eq!(d2.winner.device, "dot2-b");
        assert_eq!(d2.why, Why::Louder);
    }

    #[test]
    fn passive_near_end_presence_enters_peer_contention_without_kws() {
        let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
        let arbiter = Arbiter::new(store);
        let now = 50_000i64;
        arbiter
            .record_passive_presence(Claim::new("dot2-b", now, Some(-20.0)).with_calibrated(true));
        let reply =
            arbiter.inbound(Claim::new("dot2-a", now - 50, Some(-35.0)).with_calibrated(true));
        assert_eq!(reply["state"], "passive_presence");
        assert_eq!(reply["claim"]["device"], "dot2-b");
        assert!(arbiter.won_recently("dot2-b", Duration::from_secs(5)));
    }

    #[test]
    fn non_wake_capable_passive_claim_never_vetoes_active_kws() {
        // Reproduces live dot2-d (-32.99 dBFS active KWS) vs dot2-c (-16.53 dBFS
        // non-wake-capable passive presence): dot2-d must win cleanly as Solo,
        // never losing into dual silence.
        let active_d = c("dot2-d", 10_000, Some(-32.99)).with_word("你好小瑞");
        let passive_c = c("dot2-c", 9_950, Some(-16.53)).with_passive_wake_capable(Some(false));
        let dec = decide(&[active_d.clone(), passive_c.clone()], &[]).unwrap();
        assert_eq!(dec.winner.device, "dot2-d");
        assert_eq!(dec.why, Why::Solo);

        // In a 3-node round with 2 active KWS claims and 1 non-wake-capable
        // passive claim, the passive claim must not corrupt the active comparison.
        let active_b = c("dot2-b", 9_900, Some(-42.0)).with_word("你好小瑞");
        let dec3 = decide(&[active_d, active_b, passive_c], &[]).unwrap();
        assert_eq!(dec3.winner.device, "dot2-d");
        assert_eq!(dec3.why, Why::Louder);
        assert!((dec3.margin_db.unwrap() - 9.01).abs() < 0.05);
    }

    #[test]
    fn loudness_margin_compares_against_loudness_runner_up_not_earliest_peer() {
        // Reproduces live 3-claim round: dot2-c (-14.25, t=58414), dot2-d (-32.40, t=58366),
        // dot2a (-50.87, t=56895). Runner-up is dot2-d (+18.15 dB), NOT earliest dot2a (+36.62 dB).
        let claims = [
            c("dot2-c", 58_414, Some(-14.25)).with_word("你好小瑞"),
            c("dot2-d", 58_366, Some(-32.40)).with_word("你好小瑞"),
            c("dot2a", 56_895, Some(-50.87)).with_word("你好小瑞"),
        ];
        let dec = decide(&claims, &[]).unwrap();
        assert_eq!(dec.winner.device, "dot2-c");
        assert_eq!(dec.why, Why::Louder);
        assert_eq!(dec.margin_ms, Some(-48));
        assert!(
            (dec.margin_db.unwrap() - 18.15).abs() < 0.05,
            "margin_db must be vs runner-up dot2-d (~18.15 dB), got {:?}",
            dec.margin_db
        );
    }

    #[test]
    fn mixed_profile_prunes_same_profile_losers_instead_of_poisoning_all_peers() {
        // 2 Dot2 peers (`dot2-array-postaec-v1`) + 1 LX06 peer (`lx06-array-v1`):
        // loud dot2-d (-15 dBFS, t=1050) dominates far-room dot2-c (-35 dBFS, t=1000)
        // within their shared profile, so dot2-c cannot steal the win by arrival time.
        let dot2_d = c("dot2-d", 1050, Some(-15.0))
            .with_word("你好小智")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dot2_c = c("dot2-c", 1000, Some(-35.0))
            .with_word("你好小智")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let lx06_passive = c("lx06", 900, Some(-40.0))
            .with_profile_version(Some("lx06-array-v1".into()))
            .with_calibrated(false);

        let dec = decide(&[dot2_c.clone(), dot2_d.clone(), lx06_passive], &[]).unwrap();
        assert_eq!(
            dec.winner.device, "dot2-d",
            "same-profile dominance must eliminate quiet dot2-c and active KWS beats passive lx06"
        );

        // Even when lx06 also fires active KWS later (t=1080), dot2-d (t=1050) beats lx06
        // and dominated dot2-c (t=1000) stays excluded.
        let lx06_active = c("lx06", 1080, Some(-42.0))
            .with_word("你好小智")
            .with_profile_version(Some("lx06-array-v1".into()))
            .with_calibrated(false);
        let dec2 = decide(&[dot2_c, dot2_d, lx06_active], &[]).unwrap();
        assert_eq!(dec2.winner.device, "dot2-d");
        assert_eq!(dec2.why, Why::IncompleteFallback);
    }

    #[test]
    fn passive_presence_peak_does_not_ratchet_timestamp_forward() {
        let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
        let arbiter = Arbiter::new(store);
        let t0 = 100_000i64;
        arbiter.record_passive_presence(
            Claim::new("dot2-c", t0, Some(-16.53))
                .with_snr_db(Some(33.7))
                .with_calibrated(true),
        );
        // Equal-level AND quieter follow-up frames at +1s and +2s must retain -16.53 dBFS
        // anchored at t0 (NEVER advancing heard_ms to t0+1000 or t0+2000).
        for (delta, rms) in [(1_000i64, -16.53f32), (2_000, -35.0)] {
            arbiter.record_passive_presence(
                Claim::new("dot2-c", t0 + delta, Some(rms))
                    .with_snr_db(Some(14.0))
                    .with_calibrated(true),
            );
            let p = arbiter.passive_presence_for("dot2-c").unwrap();
            assert_eq!(p.rms_dbfs, Some(-16.53));
            assert_eq!(
                p.heard_ms, t0,
                "equal or quieter follow-up must not ratchet peak heard_ms forward"
            );
        }
        // Once heard_ms exceeds t0 + COALESCE_MS (2400 ms), the stale -16.53 peak
        // expires cleanly and is replaced by the current -35.0 dBFS reading.
        arbiter.record_passive_presence(
            Claim::new("dot2-c", t0 + COALESCE_MS + 100, Some(-35.0))
                .with_snr_db(Some(14.0))
                .with_calibrated(true),
        );
        let p_after = arbiter.passive_presence_for("dot2-c").unwrap();
        assert_eq!(p_after.rms_dbfs, Some(-35.0));
        assert_eq!(p_after.heard_ms, t0 + COALESCE_MS + 100);
    }

    #[test]
    fn recent_foreign_is_bounded_and_absurd_loudness_is_excluded() {
        let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
        let arbiter = Arbiter::new(store);
        let now = 200_000i64;
        for i in 0..100 {
            let _ = arbiter.inbound(
                Claim::new(format!("peer-{i:03}"), now + i, Some(-25.0)).with_calibrated(true),
            );
        }
        assert!(
            arbiter.recent_foreign_claims("dot2-d").len() <= MAX_ARBITER_DEVICES,
            "recent_foreign must be capped at {MAX_ARBITER_DEVICES}"
        );

        // Spoofed +500 dBFS claim must be excluded from loudness comparison.
        let spoof = c("spoof-peer", 1000, Some(500.0)).with_word("你好小瑞");
        let real = c("dot2-d", 1050, Some(-25.0)).with_word("你好小瑞");
        let dec = decide(&[spoof, real], &[]).unwrap();
        assert_eq!(dec.why, Why::IncompleteFallback);

        // Spoofed +500 dBFS active claim must also not poison max_active_raw
        // when two legitimate calibrated peers compete on loudness.
        let spoof2 = c("spoof-peer", 1000, Some(500.0)).with_word("你好小瑞");
        let passive_loud = c("dot2-c", 1020, Some(-15.0)).with_passive_wake_capable(Some(true));
        let passive_quiet = c("dot2-d", 1030, Some(-35.0)).with_passive_wake_capable(Some(true));
        let dec2 = decide(&[spoof2, passive_loud, passive_quiet], &[]).unwrap();
        assert_eq!(dec2.winner.device, "dot2-c");
        assert_eq!(dec2.why, Why::Louder);
    }

    #[test]
    fn passive_sticky_never_steals_from_active_kws_homogeneous_or_mixed_profile() {
        // Homogeneous profile: passive session_sticky room (-20 dBFS, eff -16) must NOT
        // steal the win from an active KWS room (-18 dBFS) when passive raw < active + 3 dB.
        let sticky_passive = c("dot2-c", 1000, Some(-20.0))
            .with_session_sticky(true)
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let active_d = c("dot2-d", 1050, Some(-18.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dec = decide(&[sticky_passive.clone(), active_d.clone()], &[]).unwrap();
        assert_eq!(
            dec.winner.device, "dot2-d",
            "quieter passive session_sticky must not steal from active KWS in homogeneous round"
        );

        // Mixed profile (Dot2 + LX06): adding lx06 must NEVER let sticky passive dot2-c
        // steal the win from active KWS dot2-d.
        let lx06_active = c("lx06", 1080, Some(-40.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("lx06-array-v1".into()));
        let dec_mixed = decide(&[sticky_passive, active_d, lx06_active], &[]).unwrap();
        assert_eq!(
            dec_mixed.winner.device, "dot2-d",
            "mixed profile must not allow passive session_sticky to steal from active KWS"
        );
    }

    #[test]
    fn passive_sticky_with_second_passive_never_steals_from_active_kws_homogeneous() {
        // Blocker #1: 3-room homogeneous round where passive sticky dot2-c
        // (raw -20.0, eff -16.0) + passive dot2-b (-18.5) compete with active KWS
        // dot2-d (-19.5). Neither passive room clears active + LOUDER_DB (-16.5),
        // so dot2-c must not hijack Step 3 `top` or steal via `sticky_only`.
        let dot2_c = c("dot2-c", 1000, Some(-20.0))
            .with_session_sticky(true)
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dot2_b = c("dot2-b", 1010, Some(-18.5))
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dot2_d = c("dot2-d", 1050, Some(-19.5))
            .with_word("你好小瑞")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));

        for perm in [
            [dot2_c.clone(), dot2_b.clone(), dot2_d.clone()],
            [dot2_d.clone(), dot2_c.clone(), dot2_b.clone()],
            [dot2_b.clone(), dot2_d.clone(), dot2_c.clone()],
        ] {
            let dec = decide(&perm, &[]).unwrap();
            assert_eq!(
                dec.winner.device, "dot2-d",
                "active KWS dot2-d must win over blocked passive sticky dot2-c and passive dot2-b"
            );
            assert_ne!(dec.why, Why::SessionSticky);
        }

        // Sub-floor passive sticky (-55.0 dBFS < -50.0 floor) must also never steal
        // from an active KWS claim (-60.0 dBFS), even though -55 >= -60 + 3.
        let subfloor_sticky = c("dot2-c", 1000, Some(-55.0))
            .with_session_sticky(true)
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let subfloor_active = c("dot2-d", 1050, Some(-60.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dec_sub = decide(&[subfloor_sticky, subfloor_active], &[]).unwrap();
        assert_eq!(dec_sub.winner.device, "dot2-d");
    }

    #[test]
    fn blocked_passive_sticky_preserves_active_vs_active_loudness_separation() {
        // Blocker #2: 3-room homogeneous round where passive sticky dot2-c
        // (raw -20.0, eff -16.0) cannot beat active dot2-d (-19.0, t=1050),
        // while dot2-d is 3.5 dB louder than far-room active dot2-e (-22.5, t=1000).
        // Blocked passive dot2-c must not hijack Step 2/3 and let far-room dot2-e
        // beat near-room dot2-d on arrival time.
        let dot2_c = c("dot2-c", 1020, Some(-20.0))
            .with_session_sticky(true)
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dot2_d = c("dot2-d", 1050, Some(-19.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dot2_e = c("dot2-e", 1000, Some(-22.5))
            .with_word("你好小瑞")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));

        let dec = decide(&[dot2_c.clone(), dot2_d.clone(), dot2_e], &[]).unwrap();
        assert_eq!(
            dec.winner.device, "dot2-d",
            "near-room active dot2-d (-19.0) must beat far-room active dot2-e (-22.5) by loudness"
        );
        assert_eq!(dec.why, Why::Louder);
        assert!(
            (dec.margin_db.unwrap() - 3.5).abs() < 0.05,
            "margin_db should reflect dot2-d vs dot2-e (~3.5 dB), got {:?}",
            dec.margin_db
        );

        // When two active claims are within LOUDER_DB (-19.0 vs -21.0), arrival time
        // decides between them, while a 4th far-room active claim (-24.0, earlier)
        // is still excluded by Step 3 tiering despite blocked passive sticky dot2-c.
        let dot2_e_close = c("dot2-e", 1000, Some(-21.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dot2_f_far = c("dot2-f", 900, Some(-24.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dec2 = decide(&[dot2_c, dot2_d, dot2_e_close, dot2_f_far], &[]).unwrap();
        assert_eq!(dec2.winner.device, "dot2-e");
        assert_eq!(dec2.why, Why::First);
    }

    #[test]
    fn mixed_profile_pruning_evaluates_all_eligible_dominators_past_blocked_or_subfloor_sticky() {
        // Blocker #3a: passive session_sticky dot2-c (raw -25.0, eff -21.0) sorts
        // ahead of active dot2-d (-22.0, t=1040) and far-room active dot2-e (-26.0,
        // t=1000) within `dot2-array-postaec-v1` alongside `lx06-array-v1`.
        // Even though passive dot2-c is blocked from dominating active claims,
        // active dot2-d (-22.0) must still dominate active dot2-e (-26.0).
        let dot2_c_passive = c("dot2-c", 1020, Some(-25.0))
            .with_session_sticky(true)
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dot2_d_active = c("dot2-d", 1040, Some(-22.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dot2_e_far = c("dot2-e", 1000, Some(-26.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let lx06_active = c("lx06", 1080, Some(-40.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("lx06-array-v1".into()))
            .with_calibrated(false);

        let dec_3a = decide(
            &[
                dot2_c_passive,
                dot2_d_active,
                dot2_e_far,
                lx06_active.clone(),
            ],
            &[],
        )
        .unwrap();
        assert_eq!(
            dec_3a.winner.device, "dot2-d",
            "active dot2-d must dominate far-room active dot2-e even when passive sticky dot2-c is sub[0]"
        );
        assert_eq!(dec_3a.why, Why::IncompleteFallback);

        // Blocker #3b: sticky dot2-c has raw -51.0 (< MIN_LOUDNESS_EVIDENCE_DBFS = -50.0)
        // so eff -47.0 sorts as sub[0], ahead of active dot2-d (-48.0, t=1040) and
        // far-room active dot2-e (-60.0, t=1000). Skipping sub-floor sub[0] must NOT
        // abort pruning for the rest of the profile group: dot2-d (-48.0 >= -50.0)
        // must still dominate dot2-e (-60.0).
        let dot2_c_subfloor_sticky = c("dot2-c", 1020, Some(-51.0))
            .with_session_sticky(true)
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dot2_d_above_floor = c("dot2-d", 1040, Some(-48.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dot2_e_quiet = c("dot2-e", 1000, Some(-60.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));

        let dec_3b = decide(
            &[
                dot2_c_subfloor_sticky.clone(),
                dot2_d_above_floor,
                dot2_e_quiet.clone(),
                lx06_active.clone(),
            ],
            &[],
        )
        .unwrap();
        assert_eq!(
            dec_3b.winner.device, "dot2-d",
            "sub-floor sticky sub[0] (-51.0) must not abort same-profile pruning by dot2-d (-48.0)"
        );
        assert_eq!(dec_3b.why, Why::IncompleteFallback);

        // Negative check for #3b: without dot2-d (-48.0), sub-floor sticky dot2-c (-51.0)
        // itself must NOT dominate dot2-e (-60.0) since dot2-c < MIN_LOUDNESS_EVIDENCE_DBFS.
        let dec_3b_neg = decide(&[dot2_c_subfloor_sticky, dot2_e_quiet, lx06_active], &[]).unwrap();
        assert_eq!(
            dec_3b_neg.winner.device, "dot2-e",
            "sub-floor sticky claim (-51.0) cannot dominate dot2-e (-60.0)"
        );
    }

    #[test]
    fn blocked_passive_never_defeats_ineligible_active_peer_or_suppresses_louder() {
        // Bug #1a: dot2-e is louder (-9.62) and earlier (t=1000) active KWS with low SNR
        // (5.52 < MIN_SNR_DB), dot2-d is active KWS (-20.0, snr=18.0, t=1050), and dot2-b
        // is a quiet blocked passive room (-36.33, snr=17.08, t=664). Adding blocked
        // passive dot2-b must NEVER let dot2-d win Step 2 `Why::Louder` over dot2-e!
        let dot2_e = c("dot2-e", 1000, Some(-9.62))
            .with_snr_db(Some(5.52))
            .with_word("你好小智")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dot2_d = c("dot2-d", 1050, Some(-20.0))
            .with_snr_db(Some(18.0))
            .with_word("你好小智")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dot2_b_far = c("dot2-b", 664, Some(-36.33))
            .with_snr_db(Some(17.08))
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));

        let dec_far = decide(&[dot2_e.clone(), dot2_d.clone(), dot2_b_far], &[]).unwrap();
        assert_eq!(
            dec_far.winner.device, "dot2-e",
            "blocked passive peer must not let dot2-d defeat low-SNR active dot2-e via Step 2"
        );
        assert_eq!(dec_far.why, Why::IncompleteFallback);

        // Bug #1b: even when blocked passive dot2-b is only 2 dB quieter than dot2-d (-22.0),
        // Step 3 must still treat evidence as incomplete and keep dot2-e in tier.
        let dot2_b_close = c("dot2-b", 664, Some(-22.0))
            .with_snr_db(Some(17.08))
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dec_close = decide(&[dot2_e, dot2_d, dot2_b_close], &[]).unwrap();
        assert_eq!(
            dec_close.winner.device, "dot2-e",
            "blocked passive peer must not cause Step 3 to drop loudness-ineligible active dot2-e"
        );
        assert_eq!(dec_close.why, Why::IncompleteFallback);

        // Bug #2: when a lone active KWS claim (-19.0, t=1050) beats blocked passive sticky
        // dot2-c (raw -25.0, eff -21.0, t=1000) and blocked passive dot2-b (raw -23.0, t=1010)
        // by >= LOUDER_DB in raw level, dot2-d must win `Why::Louder` against loudest raw
        // runner-up dot2-b (+4.0 dB), not fall back to `Why::First` with negative margin_ms.
        let active_only = c("dot2-d", 1050, Some(-19.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let passive_sticky = c("dot2-c", 1000, Some(-25.0))
            .with_session_sticky(true)
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let passive_louder_raw = c("dot2-b", 1010, Some(-23.0))
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));

        let dec_louder = decide(
            &[
                passive_sticky.clone(),
                passive_louder_raw,
                active_only.clone(),
            ],
            &[],
        )
        .unwrap();
        assert_eq!(dec_louder.winner.device, "dot2-d");
        assert_eq!(dec_louder.why, Why::Louder);
        assert!(
            (dec_louder.margin_db.unwrap() - 4.0).abs() < 0.05,
            "margin_db must compare against loudest raw blocked passive dot2-b (+4.0 dB), got {:?}",
            dec_louder.margin_db
        );

        let dec_louder_2 = decide(&[passive_sticky, active_only], &[]).unwrap();
        assert_eq!(dec_louder_2.winner.device, "dot2-d");
        assert_eq!(dec_louder_2.why, Why::Louder);
        assert!((dec_louder_2.margin_db.unwrap() - 6.0).abs() < 0.05);
    }

    #[test]
    fn mixed_profile_blocked_passive_sticky_cannot_hijack_or_eliminate_louder_passive() {
        // Bug #3a: in mixed profiles (Dot2 + LX06), loud non-sticky passive dot2-b (-16.0)
        // beats active dot2-d (-22.0) by 6 dB, while passive sticky dot2-c (raw -20.0,
        // eff -16.0) fails `raw >= -22.0 + 3.0`. Blocked passive dot2-c must NOT survive
        // and steal `Why::SessionSticky` from dot2-b.
        let dot2_b_loud = c("dot2-b", 1050, Some(-16.0))
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dot2_c_blocked_sticky = c("dot2-c", 1000, Some(-20.0))
            .with_session_sticky(true)
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dot2_d_active = c("dot2-d", 1040, Some(-22.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let lx06_passive = c("lx06", 1080, Some(-40.0))
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("lx06-array-v1".into()))
            .with_calibrated(false);

        let dec_3a = decide(
            &[
                dot2_b_loud,
                dot2_c_blocked_sticky.clone(),
                dot2_d_active.clone(),
                lx06_passive.clone(),
            ],
            &[],
        )
        .unwrap();
        assert_eq!(
            dec_3a.winner.device, "dot2-b",
            "loud non-sticky passive dot2-b (-16.0) must win, not blocked passive sticky dot2-c (-20.0)"
        );
        assert_ne!(dec_3a.why, Why::SessionSticky);

        // Bug #3b (cycle guard): dot2-b (-19.0) clears active dot2-d (-22.0) by exact 3.0 dB,
        // while blocked passive sticky dot2-c (raw -20.0, eff -16.0) is 3.0 dB higher in eff
        // than dot2-b. Blocked dot2-c must NOT eliminate dot2-b and then inherit the win after
        // dot2-b eliminates dot2-d!
        let dot2_b_exact = c("dot2-b", 1020, Some(-19.0))
            .with_passive_wake_capable(Some(true))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let dec_3b = decide(
            &[
                dot2_c_blocked_sticky,
                dot2_b_exact,
                dot2_d_active,
                lx06_passive,
            ],
            &[],
        )
        .unwrap();
        assert_eq!(
            dec_3b.winner.device, "dot2-b",
            "blocked passive sticky dot2-c must not eliminate dot2-b (-19.0) and steal win"
        );
        assert_ne!(dec_3b.why, Why::SessionSticky);
    }

    #[test]
    fn mixed_profile_sub_floor_android_bleed_yields_to_clear_dot2() {
        // Reproduces the 2026-12-03 22:09:06 incident: dot2-e hears "你好小瑞" clearly at
        // -34.63 dBFS while android-rk322x-box hears -63.21 dBFS far-room bleed with an
        // earlier heard_ms. Even across mismatched profiles, a sub-floor (< -50 dBFS)
        // claim must yield to a clear above-floor active KWS claim.
        let dot2_e = c("dot2-e", 1_000_918, Some(-34.63))
            .with_word("你好小瑞")
            .with_snr_db(Some(12.52))
            .with_echo_health(Some("healthy".into()))
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let android_box = c("android-rk322x-box-3fe5", 1_000_573, Some(-63.21))
            .with_word("你好小瑞")
            .with_profile_version(Some("android-v2".into()))
            .with_calibrated(false)
            .with_household_domain(Some(true));

        let dec = decide(&[dot2_e, android_box], &[]).unwrap();
        assert_eq!(
            dec.winner.device, "dot2-e",
            "clear above-floor dot2-e (-34.63 dBFS) must beat sub-floor cross-room android bleed (-63.21 dBFS)"
        );
    }

    #[test]
    fn opted_in_mobile_android_claim_joins_household_arbiter() {
        let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
        let arbiter = Arbiter::new(store);
        let now = crate::id::now_ms() as i64;

        // Default mobile android-v2 claim (household_domain = None) stays isolated
        // and omits `household_domain` on the wire for legacy peer compatibility.
        let mobile_default = c("android-phone", now, Some(-25.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("android-v2".into()));
        let default_wire = serde_json::to_value(&mobile_default).unwrap();
        assert!(
            default_wire.get("household_domain").is_none(),
            "None household_domain must be omitted on the wire: {default_wire}"
        );
        let resp_isolated = arbiter.inbound(mobile_default);
        assert_eq!(resp_isolated["state"], "no_round");

        // Opted-in stationary android-v2 claim (household_domain = Some(true))
        // round-trips over JSON, enters peer inbound contention, and sees open Dot2 rounds.
        let dot2_round = c("dot2-e", now + 50, Some(-34.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("dot2-array-postaec-v1".into()));
        let rid = arbiter.begin(dot2_round);

        let android_opt_in = c("android-rk322x-box-3fe5", now, Some(-63.0))
            .with_word("你好小瑞")
            .with_profile_version(Some("android-v2".into()))
            .with_household_domain(Some(true));
        let opt_in_wire = serde_json::to_value(&android_opt_in).unwrap();
        assert_eq!(opt_in_wire["household_domain"], true);
        let android_opt_in: Claim = serde_json::from_value(opt_in_wire).unwrap();
        assert_eq!(android_opt_in.household_domain, Some(true));
        let resp_opted = arbiter.inbound(android_opt_in);
        assert_eq!(resp_opted["state"], "collected");
        assert_eq!(resp_opted["claim"]["device"], "dot2-e");

        let claims = arbiter.claims_so_far(&rid);
        assert!(
            claims
                .iter()
                .any(|cl| cl.device == "android-rk322x-box-3fe5"),
            "opted-in android claim must merge into open Dot2 round: {claims:?}"
        );
        arbiter.finish(&rid);
    }
}
