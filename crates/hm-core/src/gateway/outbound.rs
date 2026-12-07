// SPDX-License-Identifier: AGPL-3.0-only

use super::transport_metrics::{
    OutboundMetrics, OUTBOUND_CONTROL_CAP, OUTBOUND_PLAY_CAP, OUTBOUND_VOICE_CAP,
};
use super::*;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Smoothed TCP RTT threshold (`50 ms`) above which a non-loopback gateway link
/// (including Tailscale Subnet Router connections SNATed onto RFC1918 LAN) is
/// treated as a constrained WAN/cellular path for media bitrate adaptation.
/// Normal home LAN Wi-Fi sits at `1.5–15 ms` and always keeps native Hi-Fi.
pub const CONSTRAINED_LINK_RTT_US: u32 = 50_000;

/// Outbound media queue depth (`96` chunks = `3.84 s`, strictly above the
/// `3.0 s` / `75`-chunk `REMOTE_PLAY_AHEAD_SECS` ceiling) proving the socket
/// cannot sustain real-time `1.0x` media drain at native bitrate.
pub const CONGESTED_MEDIA_QUEUE_CHUNKS: usize = 96;

#[derive(Default)]
pub(super) struct LinkHealth {
    rtt_us: AtomicU32,
    media_congested: AtomicBool,
}

impl LinkHealth {
    pub(super) fn set_rtt_us(&self, rtt_us: u32) {
        if rtt_us > 0 {
            self.rtt_us.store(rtt_us, Ordering::Relaxed);
        }
    }

    pub(super) fn rtt_us(&self) -> u32 {
        self.rtt_us.load(Ordering::Relaxed)
    }

    pub(super) fn mark_media_congested(&self) {
        self.media_congested.store(true, Ordering::Relaxed);
    }

    pub(super) fn is_media_congested(&self) -> bool {
        self.media_congested.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OutboundSendError {
    Full(&'static str),
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OutboundTier {
    /// Highest priority: preemption and link-control frames (`Stop`, `MuteSet`,
    /// `VolumeSet`, `HelloAck`, `TimeSet`, `ModeSet`, `MicSession`, `KwsDeploy`,
    /// `AudioEq`, `LedConfig`, `WifiConfig`, `Config*`).
    Control,
    /// Second priority: low-latency voice TTS / `wake_ack` / filler / prompt
    /// audio plus `AssistantState` presentation frames (kept ordered with voice
    /// `PlayBegin` while never blocked behind bulk media PCM).
    Voice,
    /// Third priority: bulk media (`channel == "media"`) music/story/radio PCM.
    Media,
}

#[derive(Clone)]
pub(super) struct OutboundSender {
    control_tx: mpsc::Sender<CoreFrame>,
    voice_tx: mpsc::Sender<CoreFrame>,
    media_tx: mpsc::Sender<CoreFrame>,
    metrics: Arc<OutboundMetrics>,
    link_health: Arc<LinkHealth>,
}

/// Maximum time `OutboundReceiver` holds bulk `Media` frames in user space
/// while a streaming `Voice` play (`PlayBegin`..`PlayEnd`/`Stop`) is actively
/// transmitting chunks on the same connection (`#297`). Short TTS prompts
/// ("正在播放...") finish streaming in ~350–600 ms and immediately release the
/// yield on `PlayEnd`, while long monologues automatically release after 1.5 s
/// so background media buffers never starve.
pub(super) const VOICE_STREAM_MEDIA_YIELD_MAX: std::time::Duration =
    std::time::Duration::from_millis(1_500);

/// Maximum number of recently stopped `task_id`s retained by [`OutboundReceiver`]
/// to discard stale queued playback frames overtaken by a `Control` `Stop`.
const STOPPED_TASK_HISTORY_CAP: usize = 32;

pub(super) struct OutboundReceiver {
    control_rx: mpsc::Receiver<CoreFrame>,
    voice_rx: mpsc::Receiver<CoreFrame>,
    media_rx: mpsc::Receiver<CoreFrame>,
    active_voice_play: Option<String>,
    voice_media_yield_until: Option<tokio::time::Instant>,
    stopped_tasks: VecDeque<String>,
}

#[cfg(test)]
pub(super) fn outbound_channel() -> (OutboundSender, OutboundReceiver) {
    outbound_channel_with_metrics(Arc::new(OutboundMetrics::default()))
}

pub(super) fn outbound_channel_with_metrics(
    metrics: Arc<OutboundMetrics>,
) -> (OutboundSender, OutboundReceiver) {
    let (control_tx, control_rx) = mpsc::channel(OUTBOUND_CONTROL_CAP);
    let (voice_tx, voice_rx) = mpsc::channel(OUTBOUND_VOICE_CAP);
    let (media_tx, media_rx) = mpsc::channel(OUTBOUND_PLAY_CAP);
    (
        OutboundSender {
            control_tx,
            voice_tx,
            media_tx,
            metrics,
            link_health: Arc::new(LinkHealth::default()),
        },
        OutboundReceiver {
            control_rx,
            voice_rx,
            media_rx,
            active_voice_play: None,
            voice_media_yield_until: None,
            stopped_tasks: VecDeque::with_capacity(STOPPED_TASK_HISTORY_CAP),
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayChunkPacedError {
    /// Outbound queue remained full for the entire requested wait window.
    Full(&'static str),
    /// Play is no longer active or gateway connection closed.
    Closed,
}

impl OutboundSender {
    pub(super) async fn send_tier_paced(
        &self,
        tier: OutboundTier,
        frame: CoreFrame,
        wait: std::time::Duration,
    ) -> Result<(), OutboundSendError> {
        let tx = match tier {
            OutboundTier::Control => &self.control_tx,
            OutboundTier::Voice => &self.voice_tx,
            OutboundTier::Media => &self.media_tx,
        };
        let tier_name = match tier {
            OutboundTier::Control => "control",
            OutboundTier::Voice => "voice",
            OutboundTier::Media => "play",
        };
        // Fast path: non-blocking admit when queue has capacity.
        let frame = match tx.try_send(frame) {
            Ok(()) => {
                self.observe_admitted_tier(tier);
                return Ok(());
            }
            Err(mpsc::error::TrySendError::Full(frame)) => frame,
            Err(mpsc::error::TrySendError::Closed(_)) => return Err(OutboundSendError::Closed),
        };
        // Genuine bounded backpressure: wait for the socket writer to free a slot.
        match tokio::time::timeout(wait, tx.reserve()).await {
            Ok(Ok(permit)) => {
                permit.send(frame);
                self.observe_admitted_tier(tier);
                Ok(())
            }
            Ok(Err(_)) => Err(OutboundSendError::Closed),
            Err(_) => Err(OutboundSendError::Full(tier_name)),
        }
    }

    fn observe_admitted_tier(&self, tier: OutboundTier) {
        match tier {
            OutboundTier::Control => self.metrics.observe_control_depth(self.queued_control()),
            OutboundTier::Voice => {
                self.metrics.observe_voice_depth(self.queued_voice());
                self.metrics.observe_play_depth(self.queued_play());
            }
            OutboundTier::Media => {
                let media_depth = self.queued_media();
                if media_depth >= CONGESTED_MEDIA_QUEUE_CHUNKS {
                    self.link_health.mark_media_congested();
                }
                self.metrics
                    .observe_play_depth(self.queued_voice() + media_depth);
            }
        }
    }

    pub(super) fn record_tier_dropped(&self, tier: OutboundTier) {
        match tier {
            OutboundTier::Control => {
                self.metrics.control_dropped.fetch_add(1, Ordering::SeqCst);
            }
            OutboundTier::Voice => {
                self.metrics.voice_dropped.fetch_add(1, Ordering::SeqCst);
            }
            OutboundTier::Media => {
                self.link_health.mark_media_congested();
                self.metrics.play_dropped.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    pub(super) fn link_health(&self) -> Arc<LinkHealth> {
        self.link_health.clone()
    }

    /// Classify a frame when the caller does not specify an explicit audio
    /// channel tier (`PlayChunk`/`PlayEnd` callers that know the active play's
    /// channel route directly through [`Self::send_tier`]).
    pub(super) fn default_tier_for(frame: &CoreFrame) -> OutboundTier {
        match frame {
            CoreFrame::HelloAck { .. }
            | CoreFrame::HelloReject { .. }
            | CoreFrame::TimeSet { .. }
            | CoreFrame::Stop { .. }
            | CoreFrame::MuteSet { .. }
            | CoreFrame::BluetoothSet { .. }
            | CoreFrame::VolumeSet { .. }
            | CoreFrame::ModeSet { .. }
            | CoreFrame::MicSession { .. }
            | CoreFrame::KwsDeploy { .. }
            | CoreFrame::AudioEq { .. }
            | CoreFrame::LedConfig { .. }
            | CoreFrame::WifiConfig { .. }
            | CoreFrame::ConfigStateGet { .. }
            | CoreFrame::ConfigValidate { .. }
            | CoreFrame::ConfigApply { .. }
            | CoreFrame::OtaUpgrade { .. }
            | CoreFrame::DismissImage { .. }
            | CoreFrame::CameraCapture { .. } => OutboundTier::Control,
            CoreFrame::DisplayImage { .. } => OutboundTier::Media,
            CoreFrame::Play { channel, .. } | CoreFrame::PlayBegin { channel, .. }
                if channel.as_deref() == Some("media") =>
            {
                OutboundTier::Media
            }
            CoreFrame::AssistantState { .. }
            | CoreFrame::Play { .. }
            | CoreFrame::PlayBegin { .. }
            | CoreFrame::PlayChunk { .. }
            | CoreFrame::PlayEnd { .. } => OutboundTier::Voice,
        }
    }

    pub fn queued_control(&self) -> usize {
        self.control_tx
            .max_capacity()
            .saturating_sub(self.control_tx.capacity())
    }

    pub fn queued_voice(&self) -> usize {
        self.voice_tx
            .max_capacity()
            .saturating_sub(self.voice_tx.capacity())
    }

    pub fn queued_media(&self) -> usize {
        self.media_tx
            .max_capacity()
            .saturating_sub(self.media_tx.capacity())
    }

    pub fn queued_play(&self) -> usize {
        self.queued_voice() + self.queued_media()
    }

    pub fn send(&self, frame: CoreFrame) -> Result<(), OutboundSendError> {
        let tier = Self::default_tier_for(&frame);
        self.send_tier(tier, frame)
    }

    pub fn send_tier(&self, tier: OutboundTier, frame: CoreFrame) -> Result<(), OutboundSendError> {
        match tier {
            OutboundTier::Control => match self.control_tx.try_send(frame) {
                Ok(()) => {
                    self.metrics.observe_control_depth(self.queued_control());
                    Ok(())
                }
                Err(mpsc::error::TrySendError::Full(_)) => {
                    self.metrics.control_dropped.fetch_add(1, Ordering::SeqCst);
                    Err(OutboundSendError::Full("control"))
                }
                Err(mpsc::error::TrySendError::Closed(_)) => Err(OutboundSendError::Closed),
            },
            OutboundTier::Voice => match self.voice_tx.try_send(frame) {
                Ok(()) => {
                    self.metrics.observe_voice_depth(self.queued_voice());
                    self.metrics.observe_play_depth(self.queued_play());
                    Ok(())
                }
                Err(mpsc::error::TrySendError::Full(_)) => {
                    self.metrics.voice_dropped.fetch_add(1, Ordering::SeqCst);
                    Err(OutboundSendError::Full("voice"))
                }
                Err(mpsc::error::TrySendError::Closed(_)) => Err(OutboundSendError::Closed),
            },
            OutboundTier::Media => match self.media_tx.try_send(frame) {
                Ok(()) => {
                    let media_depth = self.queued_media();
                    if media_depth >= CONGESTED_MEDIA_QUEUE_CHUNKS {
                        self.link_health.mark_media_congested();
                    }
                    self.metrics
                        .observe_play_depth(self.queued_voice() + media_depth);
                    Ok(())
                }
                Err(mpsc::error::TrySendError::Full(_)) => {
                    self.link_health.mark_media_congested();
                    self.metrics.play_dropped.fetch_add(1, Ordering::SeqCst);
                    Err(OutboundSendError::Full("play"))
                }
                Err(mpsc::error::TrySendError::Closed(_)) => Err(OutboundSendError::Closed),
            },
        }
    }
}

impl OutboundReceiver {
    fn record_stopped_task(&mut self, task_id: &str) {
        if let Some(pos) = self.stopped_tasks.iter().position(|id| id == task_id) {
            self.stopped_tasks.remove(pos);
        } else if self.stopped_tasks.len() >= STOPPED_TASK_HISTORY_CAP {
            self.stopped_tasks.pop_front();
        }
        self.stopped_tasks.push_back(task_id.to_string());
    }

    fn is_stopped_playback(&self, frame: &CoreFrame) -> bool {
        let task_id = match frame {
            CoreFrame::Play { task_id, .. }
            | CoreFrame::PlayBegin { task_id, .. }
            | CoreFrame::PlayChunk { task_id, .. }
            | CoreFrame::PlayEnd { task_id } => task_id.as_str(),
            _ => return false,
        };
        self.stopped_tasks.iter().any(|id| id == task_id)
    }

    fn observe_emitted(&mut self, frame: &CoreFrame) {
        match frame {
            CoreFrame::PlayBegin {
                task_id, channel, ..
            } if channel.as_deref() != Some("media") => {
                self.active_voice_play = Some(task_id.clone());
                self.voice_media_yield_until =
                    Some(tokio::time::Instant::now() + VOICE_STREAM_MEDIA_YIELD_MAX);
            }
            CoreFrame::PlayEnd { task_id } => {
                if self.active_voice_play.as_deref() == Some(task_id.as_str()) {
                    self.active_voice_play = None;
                    self.voice_media_yield_until = None;
                }
            }
            CoreFrame::Stop { task_id, .. } => {
                self.record_stopped_task(task_id);
                if self.active_voice_play.as_deref() == Some(task_id.as_str()) {
                    self.active_voice_play = None;
                    self.voice_media_yield_until = None;
                }
            }
            _ => {}
        }
    }

    fn media_yield_deadline(&mut self) -> Option<tokio::time::Instant> {
        let deadline = self.voice_media_yield_until?;
        if tokio::time::Instant::now() < deadline {
            Some(deadline)
        } else {
            self.active_voice_play = None;
            self.voice_media_yield_until = None;
            None
        }
    }

    pub async fn recv(&mut self) -> Option<CoreFrame> {
        if let Ok(f) = self.control_rx.try_recv() {
            self.observe_emitted(&f);
            return Some(f);
        }
        while let Ok(f) = self.voice_rx.try_recv() {
            if self.is_stopped_playback(&f) {
                continue;
            }
            self.observe_emitted(&f);
            return Some(f);
        }
        while self.media_yield_deadline().is_none() {
            match self.media_rx.try_recv() {
                Ok(f) => {
                    if self.is_stopped_playback(&f) {
                        continue;
                    }
                    self.observe_emitted(&f);
                    return Some(f);
                }
                Err(_) => break,
            }
        }
        let mut ctrl_open = true;
        let mut voice_open = true;
        let mut media_open = true;
        while ctrl_open || voice_open || media_open {
            if !ctrl_open && !voice_open {
                // No further control/voice frames can ever arrive; flush
                // remaining media immediately instead of waiting for yield TTL.
                self.active_voice_play = None;
                self.voice_media_yield_until = None;
            }
            let yield_deadline = if media_open {
                self.media_yield_deadline()
            } else {
                None
            };
            let poll_media = media_open && yield_deadline.is_none();
            let sleep_yield = async {
                match yield_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                biased;
                res = self.control_rx.recv(), if ctrl_open => match res {
                    Some(f) => {
                        self.observe_emitted(&f);
                        return Some(f);
                    }
                    None => ctrl_open = false,
                },
                res = self.voice_rx.recv(), if voice_open => match res {
                    Some(f) if self.is_stopped_playback(&f) => continue,
                    Some(f) => {
                        self.observe_emitted(&f);
                        return Some(f);
                    }
                    None => voice_open = false,
                },
                res = self.media_rx.recv(), if poll_media => match res {
                    Some(f) if self.is_stopped_playback(&f) => continue,
                    Some(f) => {
                        self.observe_emitted(&f);
                        return Some(f);
                    }
                    None => media_open = false,
                },
                _ = sleep_yield, if yield_deadline.is_some() => {
                    self.active_voice_play = None;
                    self.voice_media_yield_until = None;
                }
            }
        }
        None
    }

    pub fn try_recv(&mut self) -> Result<CoreFrame, mpsc::error::TryRecvError> {
        let mut saw_empty = false;
        let mut higher_open = false;
        match self.control_rx.try_recv() {
            Ok(f) => {
                self.observe_emitted(&f);
                return Ok(f);
            }
            Err(mpsc::error::TryRecvError::Empty) => {
                saw_empty = true;
                higher_open = true;
            }
            Err(mpsc::error::TryRecvError::Disconnected) => {}
        }
        loop {
            match self.voice_rx.try_recv() {
                Ok(f) => {
                    if self.is_stopped_playback(&f) {
                        continue;
                    }
                    self.observe_emitted(&f);
                    return Ok(f);
                }
                Err(mpsc::error::TryRecvError::Empty) => {
                    saw_empty = true;
                    higher_open = true;
                    break;
                }
                Err(mpsc::error::TryRecvError::Disconnected) => break,
            }
        }
        if !higher_open {
            self.active_voice_play = None;
            self.voice_media_yield_until = None;
        }
        if self.media_yield_deadline().is_some() {
            return Err(mpsc::error::TryRecvError::Empty);
        }
        loop {
            match self.media_rx.try_recv() {
                Ok(f) => {
                    if self.is_stopped_playback(&f) {
                        continue;
                    }
                    self.observe_emitted(&f);
                    return Ok(f);
                }
                Err(mpsc::error::TryRecvError::Empty) => {
                    saw_empty = true;
                    break;
                }
                Err(mpsc::error::TryRecvError::Disconnected) => break,
            }
        }
        if saw_empty {
            Err(mpsc::error::TryRecvError::Empty)
        } else {
            Err(mpsc::error::TryRecvError::Disconnected)
        }
    }
}

impl DeviceHub {
    // --- outbound API used by the pipeline and tools ---------------------------

    pub(super) fn resolve_device_outbound(
        st: &HubState,
        device: &str,
    ) -> Result<(u64, OutboundSender), String> {
        if let Some(&conn_id) = st.device_to_conn.get(device) {
            if let Some(conn) = st.connections.get(&conn_id) {
                return Ok((conn_id, conn.outbound.clone()));
            }
        }
        if st.connections.is_empty() {
            return Err("no gateway connected".into());
        }
        if let Some(slot) = st.devices.get(device) {
            if !slot.online {
                return Err(format!("device '{device}' is offline"));
            }
            if let Some(conn) = st.connections.get(&slot.generation) {
                return Ok((slot.generation, conn.outbound.clone()));
            }
            return Err(format!("no live gateway for device '{device}'"));
        }
        // Test-only fallback for unit tests that attach one synthetic outbound
        // channel without registering a HelloDevice. Never runs in production
        // or when any real gateway has registered devices.
        #[cfg(test)]
        if st.connections.len() == 1 {
            if let Some((&conn_id, conn)) = st.connections.iter().next() {
                if conn.devices.is_empty() {
                    return Ok((conn_id, conn.outbound.clone()));
                }
            }
        }
        Err(format!("no live gateway for device '{device}'"))
    }

    fn send_via_outbound(&self, tx: &OutboundSender, frame: CoreFrame) -> Result<(), String> {
        let tier = OutboundSender::default_tier_for(&frame);
        self.send_via_outbound_tier(tx, tier, frame)
    }

    pub(super) fn send_via_outbound_tier(
        &self,
        tx: &OutboundSender,
        tier: OutboundTier,
        frame: CoreFrame,
    ) -> Result<(), String> {
        match tx.send_tier(tier, frame) {
            Ok(()) => Ok(()),
            Err(OutboundSendError::Full(tier)) => {
                let mut st = self.lock_state();
                st.record(
                    "outbound_backpressure",
                    json!({
                        "tier": tier,
                        "control_queued": tx.queued_control(),
                        "voice_queued": tx.queued_voice(),
                        "media_queued": tx.queued_media(),
                        "play_queued": tx.queued_play(),
                        "control_dropped": self.transport_tasks.outbound.control_dropped.load(Ordering::SeqCst),
                        "voice_dropped": self.transport_tasks.outbound.voice_dropped.load(Ordering::SeqCst),
                        "play_dropped": self.transport_tasks.outbound.play_dropped.load(Ordering::SeqCst),
                    }),
                );
                Err(format!("gateway outbound {tier} queue full"))
            }
            Err(OutboundSendError::Closed) => Err("gateway connection closed".into()),
        }
    }

    pub(super) fn send_to_device(&self, device: &str, frame: CoreFrame) -> Result<(), String> {
        let tx = {
            let st = self.lock_state();
            Self::resolve_device_outbound(&st, device)?.1
        };
        self.send_via_outbound(&tx, frame)
    }

    pub(super) fn send_to_play(&self, play_id: &str, frame: CoreFrame) -> Result<(), String> {
        let (tx, tier) = {
            let st = self.lock_state();
            if let Some(play) = st.active_plays.get(play_id) {
                let tx = st
                    .connections
                    .get(&play.generation)
                    .map(|c| c.outbound.clone())
                    .ok_or_else(|| "gateway connection closed".to_string())?;
                let tier = if matches!(frame, CoreFrame::Stop { .. }) {
                    OutboundTier::Control
                } else if play.channel == "media" {
                    OutboundTier::Media
                } else {
                    OutboundTier::Voice
                };
                (tx, tier)
            } else if st.connections.is_empty() {
                return Err("no gateway connected".into());
            } else {
                return Err(format!("no active gateway for play '{play_id}'"));
            }
        };
        self.send_via_outbound_tier(&tx, tier, frame)
    }

    pub(super) fn device_generation(st: &HubState, device: &str) -> u64 {
        st.device_to_conn
            .get(device)
            .copied()
            .or_else(|| st.devices.get(device).map(|d| d.generation))
            .unwrap_or(st.generation)
    }

    /// Submit a play; returns a ticket whose receipt resolves on the first
    /// terminal stage (device_confirmed / failed / unknown). The play id is
    /// fresh per submission so concurrent plays never collide. The play is
    /// registered as active until a terminal/stop/finish receipt retires it,
    /// so stops can reach it whatever channel it runs on.
    /// Send a WifiConfig change and return a waiter for the watchdog's
    /// WifiState reply (oneshot per device; a second concurrent change
    /// replaces the first waiter).
    pub fn wifi_config(
        &self,
        device: &str,
        ssid: String,
        psk: String,
    ) -> Result<oneshot::Receiver<DeviceEvent>, String> {
        // v1 mechanism: a privileged frame only goes to a device that
        // declares the capability. An undeclared device keeps every OTHER
        // function — this is an operation-level refusal, never a disconnect.
        if !self.device_supports(device, "wifi") {
            return Err(format!("device '{device}' has no wifi capability"));
        }
        let (tx, rx) = oneshot::channel();
        {
            let mut st = self.lock_state();
            let gen_id = Self::device_generation(&st, device);
            st.pending_wifi.insert(device.to_string(), tx);
            st.pending_wifi_gen.insert(device.to_string(), gen_id);
        }
        if let Err(e) = self.send_to_device(device, CoreFrame::WifiConfig { ssid, psk }) {
            let mut st = self.lock_state();
            st.pending_wifi.remove(device);
            st.pending_wifi_gen.remove(device);
            return Err(e);
        }
        Ok(rx)
    }

    /// v1 mechanism (#8/#13): set the device's mute latch. Returns the
    /// task id and a waiter for the correlated `MuteState` fact — the
    /// DEVICE's receipt is the only success proof (a send is not an
    /// application). The waiter resolves when a MuteState naming this
    /// task_id arrives on the SAME connection generation; a key press, a
    /// boot report, or a receipt that crossed a generation settles nothing,
    /// and the caller's timeout then reports an honest `unknown`.
    pub fn mute_set(
        &self,
        device: &str,
        muted: bool,
    ) -> Result<(String, oneshot::Receiver<GatewayFrame>), String> {
        if !self.device_supports(device, "remote_mute") {
            return Err(format!("device '{device}' has no remote_mute capability"));
        }
        let task_id = id::next("M");
        let (tx, rx) = oneshot::channel();
        {
            let mut st = self.lock_state();
            // Codex audit P1: a cached descriptor is not an online device.
            // A mute command to an offline speaker would silently do nothing
            // and time out — refuse it up front with the real reason.
            if !st.devices.get(device).is_some_and(|d| d.online) {
                return Err(format!("device '{device}' is offline"));
            }
            st.record(
                "mute_request",
                json!({ "device": device, "muted": muted, "task_id": task_id }),
            );
            let generation = Self::device_generation(&st, device);
            st.pending.insert(
                task_id.clone(),
                PendingWaiter {
                    sender: tx,
                    generation,
                },
            );
        }
        let frame = CoreFrame::MuteSet {
            task_id: task_id.clone(),
            device: device.to_string(),
            muted,
        };
        if let Err(e) = self.send_to_device(device, frame) {
            let mut st = self.lock_state();
            st.pending.remove(&task_id);
            return Err(e);
        }
        Ok((task_id, rx))
    }

    /// (#35): send LED ring configuration (`CoreFrame::LedConfig`) to the gateway.
    pub fn send_led_config(
        &self,
        device: &str,
        night_enabled: bool,
        night_start_minute: u16,
        night_end_minute: u16,
        night_brightness_pct: u8,
        orientation_rotation: u8,
        orientation_reverse: bool,
    ) -> Result<(), String> {
        self.send_to_device(
            device,
            CoreFrame::LedConfig {
                device: device.to_string(),
                night_enabled,
                night_start_minute,
                night_end_minute,
                night_brightness_pct,
                orientation_rotation,
                orientation_reverse,
            },
        )
    }

    /// Push a validated PNG or Baseline JPEG (`SOF0`) screen-cast frame to a
    /// device declaring `"display_image"`. Routed on `OutboundTier::Media`.
    pub fn display_image(
        &self,
        device: &str,
        format: String,
        width: u32,
        height: u32,
        image_b64: String,
        duration_ms: u32,
    ) -> Result<String, String> {
        if !self.device_supports(device, "display_image") {
            return Err(format!("device '{device}' has no display_image capability"));
        }
        {
            let st = self.lock_state();
            if !st.devices.get(device).is_some_and(|d| d.online) {
                return Err(format!("device '{device}' is offline"));
            }
        }
        let task_id = id::next("IMG");
        self.send_to_device(
            device,
            CoreFrame::DisplayImage {
                device: device.to_string(),
                task_id: task_id.clone(),
                format: format.clone(),
                width,
                height,
                image_b64,
                duration_ms,
            },
        )?;
        // Record only AFTER outbound enqueue succeeds so queue-full or disconnect
        // failures never leave phantom `display_image` audit events.
        self.lock_state().record(
            "display_image",
            json!({
                "device": device,
                "task_id": task_id,
                "format": format,
                "width": width,
                "height": height,
                "duration_ms": duration_ms,
            }),
        );
        Ok(task_id)
    }

    /// Dismiss any active full-screen image preview on a device declaring
    /// `"display_image"`. Routed on `OutboundTier::Control`.
    pub fn dismiss_image(&self, device: &str) -> Result<String, String> {
        if !self.device_supports(device, "display_image") {
            return Err(format!("device '{device}' has no display_image capability"));
        }
        {
            let st = self.lock_state();
            if !st.devices.get(device).is_some_and(|d| d.online) {
                return Err(format!("device '{device}' is offline"));
            }
        }
        let task_id = id::next("IMG");
        self.send_to_device(
            device,
            CoreFrame::DismissImage {
                device: device.to_string(),
                task_id: task_id.clone(),
            },
        )?;
        // Record only AFTER outbound enqueue succeeds so queue-full or disconnect
        // failures never leave phantom `dismiss_image` audit events.
        self.lock_state().record(
            "dismiss_image",
            json!({
                "device": device,
                "task_id": task_id,
            }),
        );
        Ok(task_id)
    }

    /// Update the node-default media trim (dB, ≤0). Called on startup and on
    /// global/single-device PUT /mode so a saved value takes effect without restart.
    pub fn set_media_trim_db(&self, db: f64) {
        *crate::lock_or_recover(&self.media_trim_db, "hub.media_trim_db") = db.clamp(-12.0, 0.0);
    }

    /// Update a specific device's media trim override (dB, ≤0) without
    /// altering other gateways connected to the same Core.
    pub fn set_device_media_trim_db(&self, device: &str, db: f64) {
        crate::lock_or_recover(&self.media_trim_by_device, "hub.media_trim_by_device")
            .insert(device.to_string(), db.clamp(-12.0, 0.0));
    }

    /// Replace both default and per-device media trim values atomically.
    pub fn set_media_trim_map(&self, default_db: f64, by_device: HashMap<String, f64>) {
        *crate::lock_or_recover(&self.media_trim_db, "hub.media_trim_db") =
            default_db.clamp(-12.0, 0.0);
        let mut map =
            crate::lock_or_recover(&self.media_trim_by_device, "hub.media_trim_by_device");
        map.clear();
        for (dev, db) in by_device {
            map.insert(dev, db.clamp(-12.0, 0.0));
        }
    }

    pub fn media_trim_db(&self) -> f64 {
        *crate::lock_or_recover(&self.media_trim_db, "hub.media_trim_db")
    }

    pub fn media_trim_db_for(&self, device: &str) -> f64 {
        if let Some(&db) =
            crate::lock_or_recover(&self.media_trim_by_device, "hub.media_trim_by_device")
                .get(device)
        {
            return db;
        }
        self.media_trim_db()
    }

    pub fn known_device_count(&self) -> usize {
        self.lock_state().devices.len()
    }

    pub fn play(&self, req: PlayRequest) -> Result<PlayTicket, String> {
        let play_id = id::next("P");
        let (tx, rx) = oneshot::channel();
        let (generation, outbound) = {
            let mut st = self.lock_state();
            let (generation, outbound) = Self::resolve_device_outbound(&st, &req.device)?;
            st.pending.insert(
                play_id.clone(),
                PendingWaiter {
                    sender: tx,
                    generation,
                },
            );
            st.active_plays.insert(
                play_id.clone(),
                ActivePlay {
                    device: req.device.clone(),
                    channel: req.channel.clone(),
                    generation,
                },
            );
            (generation, outbound)
        };
        let _ = generation;
        let audio_tier = if req.channel == "media" {
            OutboundTier::Media
        } else {
            OutboundTier::Voice
        };
        if let Some(wav) = req.audio {
            use base64::Engine;
            let wav = if req.channel == "media" {
                let db = self.media_trim_db_for(&req.device);
                if db < 0.0 {
                    crate::speech::wav_gain_db(&wav, db)
                } else {
                    wav
                }
            } else {
                wav
            };
            let (sample_rate, channels, pcm) = match crate::speech::wav_pcm(&wav) {
                Some((sr, ch, pcm)) => (sr, ch, pcm),
                None => (
                    req.audio_meta.sample_rate.max(8_000),
                    req.audio_meta.channels.max(1),
                    wav.as_slice(),
                ),
            };
            let cleanup = |begin_queued: bool| {
                if begin_queued {
                    let _ = self.send_via_outbound_tier(
                        &outbound,
                        OutboundTier::Control,
                        CoreFrame::Stop {
                            task_id: play_id.clone(),
                            flush: true,
                        },
                    );
                }
                let mut st = self.lock_state();
                st.pending.remove(&play_id);
                st.active_plays.remove(&play_id);
                st.stop_sent.remove(&play_id);
            };
            let begin = CoreFrame::PlayBegin {
                task_id: play_id.clone(),
                device: req.device,
                content_ref: req.content_ref,
                audio: AudioMeta {
                    format: "pcm_s16le".into(),
                    sample_rate,
                    channels,
                },
                channel: Some(req.channel),
                text: req.text,
                barge_in: Some("stop_current".into()),
            };
            if let Err(e) = self.send_via_outbound_tier(&outbound, audio_tier, begin) {
                cleanup(false);
                return Err(e);
            }
            let frame_bytes = (channels.max(1) as usize) * 2;
            let chunk_bytes =
                (crate::speech::STREAM_PCM_CHUNK_BYTES / frame_bytes).max(1) * frame_bytes;
            for (seq, chunk) in pcm.chunks(chunk_bytes).enumerate() {
                let frame = CoreFrame::PlayChunk {
                    task_id: play_id.clone(),
                    seq: seq as u64,
                    audio_b64: base64::engine::general_purpose::STANDARD.encode(chunk),
                };
                if let Err(e) = self.send_via_outbound_tier(&outbound, audio_tier, frame) {
                    cleanup(true);
                    return Err(e);
                }
            }
            if let Err(e) = self.send_via_outbound_tier(
                &outbound,
                audio_tier,
                CoreFrame::PlayEnd {
                    task_id: play_id.clone(),
                },
            ) {
                cleanup(true);
                return Err(e);
            }
            return Ok(PlayTicket {
                play_id,
                receipt: rx,
            });
        }
        let frame = CoreFrame::Play {
            task_id: play_id.clone(),
            device: req.device,
            content_ref: req.content_ref,
            audio: req.audio_meta,
            audio_b64: None,
            channel: Some(req.channel),
            text: req.text,
            simulated_ms: req.simulated_ms,
            barge_in: Some("stop_current".into()),
        };
        if let Err(e) = self.send_via_outbound_tier(&outbound, audio_tier, frame) {
            let mut st = self.lock_state();
            st.pending.remove(&play_id);
            st.active_plays.remove(&play_id);
            st.stop_sent.remove(&play_id);
            return Err(e);
        }
        Ok(PlayTicket {
            play_id,
            receipt: rx,
        })
    }

    /// Does the (last-seen) descriptor for this device advertise a
    /// capability? The v0.3 stream gate (`play_stream`) and any future
    /// additive frame consult this before sending.
    pub fn device_supports(&self, device: &str, cap: &str) -> bool {
        let st = self.lock_state();
        st.devices
            .get(device)
            .map(|d| d.descriptor.capabilities.iter().any(|c| c == cap))
            .unwrap_or(false)
    }

    /// Gateway software identifier owning this device (from `Hello.gateway`,
    /// e.g. `"home-mate-gateway-esp32"`, `"home-mate-gateway-android"`).
    pub fn device_gateway_name(&self, device: &str) -> Option<String> {
        let st = self.lock_state();
        let conn_id = st.device_to_conn.get(device)?;
        st.connections.get(conn_id).map(|c| c.gateway.clone())
    }

    #[cfg(test)]
    pub(crate) fn register_test_device_with_gateway(&self, device: &str, gateway: &str) {
        let (tx, _rx) = outbound_channel();
        let mut st = self.lock_state();
        let conn_id = st.connections.len() as u64 + 1;
        st.connections.insert(
            conn_id,
            ConnSlot {
                gateway: gateway.to_string(),
                gateway_version: Some("0.1.0".into()),
                protocol_operating: 2,
                peer_addr: None,
                local_addr: None,
                authenticated: true,
                devices: [device.to_string()].into_iter().collect(),
                outbound: tx,
                retirement: None,
            },
        );
        st.device_to_conn.insert(device.to_string(), conn_id);
    }

    /// v0.3: open a streamed play. Registers pending/active exactly like
    /// [`play`] so stops and receipts find it; the ticket resolves on the
    /// first terminal stage (device_confirmed after the device drained the
    /// last chunk, or failed). Errors when the device lacks `play_stream`
    /// — callers fall back to whole-WAV `play`.
    pub fn play_begin(
        &self,
        device: &str,
        channel: &str,
        sample_rate: u32,
        text: Option<String>,
    ) -> Result<PlayTicket, String> {
        self.play_begin_ref(device, channel, sample_rate, text, None)
    }

    /// v0.3 with an explicit provenance ref: music needs `music:<source>:<id>`
    /// so a trace says what was played (the TTS default is meaningless there).
    pub fn play_begin_ref(
        &self,
        device: &str,
        channel: &str,
        sample_rate: u32,
        text: Option<String>,
        content_ref: Option<String>,
    ) -> Result<PlayTicket, String> {
        if !self.device_supports(device, "play_stream") {
            return Err(format!("device '{device}' has no play_stream capability"));
        }
        let play_id = id::next("P");
        let (tx, rx) = oneshot::channel();
        let outbound = {
            let mut st = self.lock_state();
            let (generation, outbound) = Self::resolve_device_outbound(&st, device)?;
            st.pending.insert(
                play_id.clone(),
                PendingWaiter {
                    sender: tx,
                    generation,
                },
            );
            st.active_plays.insert(
                play_id.clone(),
                ActivePlay {
                    device: device.to_string(),
                    channel: channel.to_string(),
                    generation,
                },
            );
            outbound
        };
        let frame = CoreFrame::PlayBegin {
            task_id: play_id.clone(),
            device: device.to_string(),
            content_ref: content_ref.unwrap_or_else(|| format!("tts:stream-{}", id::next("V"))),
            audio: AudioMeta {
                format: "pcm_s16le".into(),
                sample_rate,
                channels: 1,
            },
            channel: Some(channel.to_string()),
            text,
            barge_in: Some("stop_current".into()),
        };
        let audio_tier = if channel == "media" {
            OutboundTier::Media
        } else {
            OutboundTier::Voice
        };
        if let Err(e) = self.send_via_outbound_tier(&outbound, audio_tier, frame) {
            let mut st = self.lock_state();
            st.pending.remove(&play_id);
            st.active_plays.remove(&play_id);
            st.stop_sent.remove(&play_id);
            return Err(e);
        }
        Ok(PlayTicket {
            play_id,
            receipt: rx,
        })
    }

    /// v0.3: append raw S16LE PCM bytes to an open stream. The caller owns
    /// the seq (monotonic from 0, exactly +1 per chunk).
    pub fn play_chunk(&self, play_id: &str, seq: u64, pcm: &[u8]) -> Result<(), String> {
        use base64::Engine;
        self.send_to_play(
            play_id,
            CoreFrame::PlayChunk {
                task_id: play_id.to_string(),
                seq,
                audio_b64: base64::engine::general_purpose::STANDARD.encode(pcm),
            },
        )
    }

    /// Async backpressure-aware variant of [`Self::play_chunk`]: fast-paths via
    /// `try_send`, and when the bounded outbound tier is temporarily full waits
    /// up to `wait` for the socket writer to drain a slot without holding any
    /// hub lock. Returns `Err(PlayChunkPacedError::Full(..))` if the slice
    /// times out so callers can check cancellation/barge-in before retrying or
    /// calling [`Self::record_play_chunk_backpressure`].
    pub async fn play_chunk_paced(
        &self,
        play_id: &str,
        seq: u64,
        pcm: &[u8],
        wait: std::time::Duration,
    ) -> Result<(), PlayChunkPacedError> {
        let (tx, tier) = {
            let st = self.lock_state();
            let Some(play) = st.active_plays.get(play_id) else {
                return Err(PlayChunkPacedError::Closed);
            };
            let Some(conn) = st.connections.get(&play.generation) else {
                return Err(PlayChunkPacedError::Closed);
            };
            let tier = if play.channel == "media" {
                OutboundTier::Media
            } else {
                OutboundTier::Voice
            };
            (conn.outbound.clone(), tier)
        };
        use base64::Engine;
        let frame = CoreFrame::PlayChunk {
            task_id: play_id.to_string(),
            seq,
            audio_b64: base64::engine::general_purpose::STANDARD.encode(pcm),
        };
        match tx.send_tier_paced(tier, frame, wait).await {
            Ok(()) => Ok(()),
            Err(OutboundSendError::Full(name)) => Err(PlayChunkPacedError::Full(name)),
            Err(OutboundSendError::Closed) => Err(PlayChunkPacedError::Closed),
        }
    }

    /// Record drop/backpressure telemetry when a paced streaming caller gives
    /// up after exhausting its backpressure budget.
    pub fn record_play_chunk_backpressure(&self, play_id: &str) {
        let tx_and_tier = {
            let st = self.lock_state();
            st.active_plays.get(play_id).and_then(|play| {
                let conn = st.connections.get(&play.generation)?;
                let tier = if play.channel == "media" {
                    OutboundTier::Media
                } else {
                    OutboundTier::Voice
                };
                Some((conn.outbound.clone(), tier))
            })
        };
        if let Some((tx, tier)) = tx_and_tier {
            tx.record_tier_dropped(tier);
            let tier_name = match tier {
                OutboundTier::Control => "control",
                OutboundTier::Voice => "voice",
                OutboundTier::Media => "play",
            };
            let mut st = self.lock_state();
            st.record(
                "outbound_backpressure",
                json!({
                    "tier": tier_name,
                    "control_queued": tx.queued_control(),
                    "voice_queued": tx.queued_voice(),
                    "media_queued": tx.queued_media(),
                    "play_queued": tx.queued_play(),
                    "control_dropped": self.transport_tasks.outbound.control_dropped.load(Ordering::SeqCst),
                    "voice_dropped": self.transport_tasks.outbound.voice_dropped.load(Ordering::SeqCst),
                    "play_dropped": self.transport_tasks.outbound.play_dropped.load(Ordering::SeqCst),
                }),
            );
        }
    }

    /// v0.3: close a stream (the last chunk was already sent). The device
    /// finishes per its EOS semantics and answers device_confirmed.
    pub fn play_end(&self, play_id: &str) -> Result<(), String> {
        self.send_to_play(
            play_id,
            CoreFrame::PlayEnd {
                task_id: play_id.to_string(),
            },
        )
    }

    /// Send Stop for every active play on a device (any channel). Returns
    /// the play ids the stop requests were submitted for; confirmations
    /// arrive later as stop_receipts.
    pub fn stop_all_plays(&self, device: &str) -> Vec<String> {
        let ids: Vec<String> = {
            let st = self.lock_state();
            st.active_plays
                .iter()
                .filter(|(id, p)| p.device == device && !st.stop_sent.contains(*id))
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in &ids {
            if self.stop(id).is_err() {
                tracing::warn!(play = %id, "stop submit failed");
            }
        }
        ids
    }

    /// Drop a device's active plays from the registry WITHOUT asking the
    /// device to stop (R1d). The device already cut the channel on its own
    /// near-end reflex; this is the bookkeeping half only, so no Stop is put
    /// behind the core's TTS queue (the exact 1.9 s the local reflex removed).
    pub fn forget_plays(&self, device: &str) -> Vec<String> {
        let mut st = self.lock_state();
        let ids: Vec<String> = st
            .active_plays
            .iter()
            .filter(|(_, p)| p.device == device)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &ids {
            st.active_plays.remove(id);
            st.stop_sent.remove(id);
            Self::resolve_stop_waiters(&mut st, id, StopOutcome::unknown("forgotten_play"));
        }
        ids
    }

    /// Forget ONE play without asking the device to stop. The core uses this
    /// when no receipt can arrive any more (device stalled after `play_end`,
    /// or a local stop already cleared the channel): keeping the entry would
    /// leave `activity`/LED claiming the device is speaking.
    pub fn forget_play(&self, play_id: &str) {
        let mut st = self.lock_state();
        st.active_plays.remove(play_id);
        st.stop_sent.remove(play_id);
        st.pending.remove(play_id);
        Self::resolve_stop_waiters(&mut st, play_id, StopOutcome::unknown("forgotten_play"));
    }

    /// Active plays on a device (voice + media) as (play_id, info), for
    /// status views.
    /// Is this play still live? A stop receipt (or the device's own
    /// PlayFinished) removes it — that is the cancellation signal a media
    /// streamer polls between chunks, so a stop releases the decoder and the
    /// HTTP response instead of draining the rest of the song.
    pub fn play_active(&self, play_id: &str) -> bool {
        self.lock_state().active_plays.contains_key(play_id)
    }

    pub fn active_plays_for(&self, device: &str) -> Vec<(String, ActivePlay)> {
        let st = self.lock_state();
        let mut v: Vec<(String, ActivePlay)> = st
            .active_plays
            .iter()
            .filter(|(_, p)| p.device == device)
            .map(|(id, p)| (id.clone(), p.clone()))
            .collect();
        v.sort_by(|a, b| a.1.channel.cmp(&b.1.channel));
        v
    }

    /// Which device/channel a play id belongs to. The waiting cue's policy
    /// (R1g/P4) needs to know WHAT started besides the cue — media starts
    /// are not in the pipeline's own output map.
    /// A late accepted/sent receipt for a stopped play has no authority to
    /// supersede a newer cue, even while its stop receipt is outstanding.
    pub fn play_accepts_output(&self, play_id: &str) -> bool {
        let state = self.lock_state();
        state.active_plays.contains_key(play_id) && !state.stop_sent.contains(play_id)
    }

    pub fn play_info(&self, play_id: &str) -> Option<(String, String)> {
        let st = self.lock_state();
        st.active_plays
            .get(play_id)
            .map(|p| (p.device.clone(), p.channel.clone()))
    }

    /// Does the hub know this device id (online or last-seen)?
    pub fn device_exists(&self, device: &str) -> bool {
        self.lock_state().devices.contains_key(device)
    }

    /// True when `device` is an Android mobile/panel gateway (detected from its
    /// announced `audio_profile`, `model`, `profile_version`, or owning `gateway`
    /// name, falling back to the `android-` stable_id prefix).
    pub fn is_android_device(&self, device: &str) -> bool {
        let st = self.lock_state();
        if let Some(slot) = st.devices.get(device) {
            let profile = slot.descriptor.audio_profile.to_ascii_lowercase();
            if profile.starts_with("android_") || profile == "android" {
                return true;
            }
            if slot
                .descriptor
                .model
                .to_ascii_lowercase()
                .contains("android")
            {
                return true;
            }
            if Self::is_mobile_profile_version(slot.profile_version.as_deref()) {
                return true;
            }
            if let Some(conn) = st.connections.get(&slot.generation) {
                if conn.gateway.to_ascii_lowercase().contains("android") {
                    return true;
                }
            }
        }
        device.to_ascii_lowercase().starts_with("android-")
    }

    /// True when `device` is a Xiaomi AI Speaker Pro (`LX06`) gateway (detected
    /// from its announced `model`, `audio_profile`, or owning `gateway` name,
    /// falling back to the `lx06` stable_id prefix).
    pub fn is_lx06_device(&self, device: &str) -> bool {
        let st = self.lock_state();
        if let Some(slot) = st.devices.get(device) {
            if slot.descriptor.model.eq_ignore_ascii_case("lx06") {
                return true;
            }
            let profile = slot.descriptor.audio_profile.to_ascii_lowercase();
            if profile.starts_with("lx06_") || profile == "lx06" {
                return true;
            }
            if let Some(conn) = st.connections.get(&slot.generation) {
                if conn.gateway.to_ascii_lowercase().contains("lx06") {
                    return true;
                }
            }
        }
        let lower = device.to_ascii_lowercase();
        lower == "lx06" || lower.starts_with("lx06-") || lower.starts_with("lx06_")
    }

    /// Classify `device` into its legacy hardware KWS sensitivity family.
    /// New gateway families should self-declare `default_kws_threshold` /
    /// `default_kws_score` on [`HelloDevice`] (see [`Self::hello_kws_defaults`])
    /// rather than adding enum variants here.
    pub fn kws_device_class(&self, device: &str) -> crate::voice::DeviceKwsClass {
        if self.is_android_device(device) {
            crate::voice::DeviceKwsClass::Android
        } else if self.is_lx06_device(device) {
            crate::voice::DeviceKwsClass::Lx06
        } else {
            crate::voice::DeviceKwsClass::Standard
        }
    }

    /// Optional hardware-calibrated KWS defaults announced by `device` in its
    /// `HelloDevice` descriptor (finite and within contract bounds).
    pub fn hello_kws_defaults(&self, device: &str) -> (Option<f64>, Option<f64>) {
        let st = self.lock_state();
        let Some(slot) = st.devices.get(device) else {
            return (None, None);
        };
        let threshold = slot
            .descriptor
            .default_kws_threshold
            .filter(|v| v.is_finite() && (0.01..=1.0).contains(v));
        let score = slot
            .descriptor
            .default_kws_score
            .filter(|v| v.is_finite() && (0.1..=20.0).contains(v));
        (threshold, score)
    }

    pub fn stop(&self, play_id: &str) -> Result<(), String> {
        self.lock_state().stop_sent.insert(play_id.to_string());
        let res = self.send_to_play(
            play_id,
            CoreFrame::Stop {
                task_id: play_id.into(),
                flush: true,
            },
        );
        if res.is_err() {
            self.lock_state().stop_sent.remove(play_id);
        }
        res
    }

    /// Register before enqueueing, atomically bound to the play's connection
    /// generation so a reconnect can never interleave and send a stale Stop
    /// onto a newer connection. Only a matching hardware flush can confirm.
    pub fn stop_and_wait(&self, play_id: &str) -> StopSubmission {
        let (tx, receiver) = oneshot::channel();
        let mut st = self.lock_state();
        let Some(play) = st.active_plays.get(play_id) else {
            return StopSubmission::NoActivePlay;
        };
        let generation = play.generation;
        let outbound = match st.connections.get(&generation) {
            Some(conn) => conn.outbound.clone(),
            None if st.connections.is_empty() => {
                return StopSubmission::SendFailed {
                    reason: "no gateway connected".into(),
                };
            }
            None => {
                return StopSubmission::SendFailed {
                    reason: format!(
                        "stale_connection_generation:play={generation},current={}",
                        st.generation
                    ),
                };
            }
        };
        let stop_id = id::next("STOP");
        st.stop_sent.insert(play_id.to_string());
        st.stop_waiters
            .entry(play_id.to_string())
            .or_default()
            .push(tx);
        st.record(
            "stop_submitted",
            json!({"stop_id": stop_id, "play_id": play_id, "connection_generation": generation}),
        );
        if let Err(err) = outbound.send(CoreFrame::Stop {
            task_id: play_id.into(),
            flush: true,
        }) {
            let reason = match err {
                OutboundSendError::Full(tier) => {
                    st.record(
                        "outbound_backpressure",
                        json!({
                            "tier": tier,
                            "play_id": play_id,
                            "control_queued": outbound.queued_control(),
                            "play_queued": outbound.queued_play(),
                        }),
                    );
                    format!("gateway outbound {tier} queue full")
                }
                OutboundSendError::Closed => "gateway connection closed".to_string(),
            };
            st.stop_sent.remove(play_id);
            Self::resolve_stop_waiters(
                &mut st,
                play_id,
                StopOutcome::unknown(format!("send_failed:{reason}")),
            );
            return StopSubmission::SendFailed { reason };
        }
        StopSubmission::Accepted {
            stop_id,
            play_id: play_id.into(),
            connection_generation: generation,
            receiver,
        }
    }

    pub(super) fn resolve_stop_waiters(
        st: &mut HubState,
        play_id: &str,
        outcome: StopOutcome,
    ) -> usize {
        let waiters = st.stop_waiters.remove(play_id).unwrap_or_default();
        let n = waiters.len();
        for tx in waiters {
            let _ = tx.send(outcome.clone());
        }
        n
    }

    /// M6a (旧代回执不结算): true when this receipt belongs to a play from a
    /// DIFFERENT connection generation, or names a play a teardown already
    /// retired. Such a fact is recorded and dropped — the gateway clears its
    /// audio state when its link dies, so a receipt that crosses a generation
    /// is stale evidence, and letting it settle a waiter or emit an event
    /// would turn old state into a new action.
    pub(super) fn receipt_is_stale(
        st: &mut HubState,
        play_id: &str,
        generation: u64,
        payload: serde_json::Value,
    ) -> bool {
        let origin = st
            .active_plays
            .get(play_id)
            .map(|p| p.generation)
            .or_else(|| st.pending.get(play_id).map(|w| w.generation));
        let stale = match origin {
            Some(g) => g != generation,
            // No live record: either an unknown id on a LIVE connection
            // (harmless late fact) or one this hub retired (cross-generation).
            None => st.retired_plays.contains(play_id) || !st.conn_is_live(generation),
        };
        if stale {
            st.record(
                "stale_receipt",
                json!({
                    "play_id": play_id,
                    "origin_generation": origin,
                    "generation": generation,
                    "payload": payload,
                }),
            );
        }
        stale
    }

    /// R1j/P1: hand the compiled keyword file to the device gateway, which
    /// owns asset validation/write/restart. The receipt arrives later.
    /// `intents` is the deployed word→intent map (contract v0.33); pass an
    /// empty slice to a gateway that did not declare `KWS_INTENTS_CAPABILITY`.
    pub fn kws_deploy(
        &self,
        device: &str,
        keywords: &str,
        retreat_words: &[String],
        intents_hash: &str,
        intents: &[(String, String)],
        threshold: Option<f32>,
        score: Option<f32>,
    ) -> Result<(), String> {
        self.send_to_device(
            device,
            CoreFrame::KwsDeploy {
                device: device.into(),
                keywords: keywords.into(),
                retreat_words: retreat_words.to_vec(),
                intents_hash: intents_hash.into(),
                intents: intents.to_vec(),
                threshold,
                score,
            },
        )
    }

    /// M6c-2: hand the output tone to one device. The gateway clamps and
    /// applies it live; this is configuration, not a play.
    pub fn audio_eq(
        &self,
        device: &str,
        curve: &str,
        bands: &[(f32, f32, f32)],
    ) -> Result<(), String> {
        self.send_to_device(
            device,
            CoreFrame::AudioEq {
                device: device.into(),
                curve: curve.into(),
                bands: bands
                    .iter()
                    .map(|&(freq, gain_db, q)| EqBand { freq, gain_db, q })
                    .collect(),
            },
        )
    }

    pub fn volume_set(&self, device: &str, value: f64) -> Result<String, String> {
        let play_id = id::next("P");
        {
            let mut st = self.lock_state();
            let gen_id = Self::device_generation(&st, device);
            st.volume_pending
                .insert(play_id.clone(), device.to_string());
            st.volume_pending_gen.insert(play_id.clone(), gen_id);
        }
        if let Err(e) = self.send_to_device(
            device,
            CoreFrame::VolumeSet {
                task_id: play_id.clone(),
                device: device.into(),
                value,
                unit: "linear".into(),
            },
        ) {
            let mut st = self.lock_state();
            st.volume_pending.remove(&play_id);
            st.volume_pending_gen.remove(&play_id);
            return Err(e);
        }
        Ok(play_id)
    }

    pub fn mode_set(&self, device: &str, requested: &str) -> Result<(), String> {
        self.send_to_device(
            device,
            CoreFrame::ModeSet {
                device: device.into(),
                duplex_requested: requested.into(),
            },
        )
    }

    /// v0.2: request a device mic session (start/stop, continuous mode).
    pub fn mic_session(&self, device: &str, action: &str) -> Result<(), String> {
        self.send_to_device(
            device,
            CoreFrame::MicSession {
                device: device.into(),
                action: action.into(),
                mode: Some("continuous".into()),
            },
        )
    }

    /// v0.2 (G4): project the assistant interaction state for a device
    /// (LED presentation mapping lives in the gateway). Fire-and-forget on
    /// purpose: presentation must never back-pressure interaction semantics.
    pub fn assistant_state(&self, device: &str, state: &str) -> Result<(), String> {
        self.send_to_device(
            device,
            CoreFrame::AssistantState {
                device: device.into(),
                state: state.into(),
            },
        )
    }

    /// A device with audio_out capability, currently online: prefers the local
    /// loopback speaker gateway over remote LAN/Android clients, then stable_id.
    pub fn primary_audio_out(&self) -> Option<HelloDevice> {
        let st = self.lock_state();
        let mut devs: Vec<(bool, &DeviceSlot)> = st
            .devices
            .values()
            .filter(|d| d.online && d.descriptor.capabilities.iter().any(|c| c == "audio_out"))
            .map(|d| {
                let is_loopback = st
                    .connections
                    .get(&d.generation)
                    .is_some_and(HubState::conn_is_loopback);
                (is_loopback, d)
            })
            .collect();
        devs.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.descriptor.stable_id.cmp(&b.1.descriptor.stable_id))
        });
        devs.first().map(|(_, d)| d.descriptor.clone())
    }

    /// Every online device with audio_out, sorted — the tone is a device
    /// property, so a push goes to all of them.
    pub fn audio_out_devices(&self) -> Vec<String> {
        self.devices_with_cap("audio_out")
    }

    /// Count of currently online devices across all live gateway connections.
    pub fn online_device_count(&self) -> usize {
        self.lock_state()
            .devices
            .values()
            .filter(|d| d.online)
            .count()
    }

    /// Device ids currently online across all live gateway connections.
    pub fn online_device_ids(&self) -> Vec<String> {
        self.lock_state()
            .devices
            .iter()
            .filter(|(_, d)| d.online)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Last announced `profile_version` for `device`, if any.
    pub fn device_profile_version(&self, device: &str) -> Option<String> {
        self.lock_state()
            .devices
            .get(device)
            .and_then(|d| d.profile_version.clone())
    }

    /// True if `profile_version` identifies a portable/mobile gateway that sits
    /// outside the fixed household speaker acoustic domain (e.g. `"android-v2"`).
    pub fn is_mobile_profile_version(pv: Option<&str>) -> bool {
        pv.map(str::trim).is_some_and(|v| {
            v.eq_ignore_ascii_case("android-v2") || v.to_ascii_lowercase().starts_with("android-")
        })
    }

    /// True when `device` is served over a local loopback connection (or a
    /// synthetic test connection without `peer_addr`), false for remote LAN /
    /// Tailscale gateways.
    pub fn device_is_loopback(&self, device: &str) -> bool {
        let st = self.lock_state();
        if let Some(conn) = st
            .device_to_conn
            .get(device)
            .and_then(|id| st.connections.get(id))
            .or_else(|| {
                st.devices
                    .get(device)
                    .and_then(|d| st.connections.get(&d.generation))
            })
        {
            return conn
                .peer_addr
                .is_none_or(|p| crate::net::is_loopback_ip(p.ip()));
        }
        if let Some(slot) = st.devices.get(device) {
            if slot.reserved_loopback {
                return true;
            }
            if !st.connections.is_empty() {
                return false;
            }
        }
        true
    }

    /// True when `device` is connected over a constrained WAN / VPN / cellular
    /// path where `<= 24 kHz` media decimation prevents TCP congestion underruns,
    /// while returning `false` for both local loopback speakers AND low-RTT home
    /// LAN Wi-Fi gateways so everyday LAN listening keeps native `44.1 / 48 kHz` Hi-Fi.
    pub fn device_prefers_compact_media(&self, device: &str) -> bool {
        let st = self.lock_state();
        let Some(conn) = st
            .device_to_conn
            .get(device)
            .and_then(|id| st.connections.get(id))
            .or_else(|| {
                st.devices
                    .get(device)
                    .and_then(|d| st.connections.get(&d.generation))
            })
        else {
            return false;
        };
        let Some(peer) = conn.peer_addr else {
            return false;
        };
        let ip = peer.ip();
        if crate::net::is_loopback_ip(ip) {
            return false;
        }
        if crate::net::is_cgnat_vpn_ip(ip) || !crate::net::is_private_lan_ip(ip) {
            return true;
        }
        let health = conn.outbound.link_health();
        health.rtt_us() >= CONSTRAINED_LINK_RTT_US || health.is_media_congested()
    }

    /// Current user-space `media_tx` queue depth (frames) for `device`'s owning
    /// gateway connection (`0` if disconnected). Used by `MusicRuntime::pump`
    /// to avoid piling hundreds of media chunks behind a stalled remote socket.
    pub fn device_media_queue_depth(&self, device: &str) -> usize {
        let st = self.lock_state();
        st.device_to_conn
            .get(device)
            .and_then(|id| st.connections.get(id))
            .or_else(|| {
                st.devices
                    .get(device)
                    .and_then(|d| st.connections.get(&d.generation))
            })
            .map(|c| c.outbound.queued_media())
            .unwrap_or(0)
    }

    /// Latch `media_congested` on `device`'s owning gateway connection when
    /// sustained backpressure proves the link cannot sustain native bitrate.
    pub fn mark_device_media_congested(&self, device: &str) {
        let st = self.lock_state();
        if let Some(conn) = st
            .device_to_conn
            .get(device)
            .and_then(|id| st.connections.get(id))
            .or_else(|| {
                st.devices
                    .get(device)
                    .and_then(|d| st.connections.get(&d.generation))
            })
        {
            conn.outbound.link_health().mark_media_congested();
        }
    }

    #[cfg(test)]
    pub(crate) fn set_device_link_rtt_us_for_test(&self, device: &str, rtt_us: u32) {
        let st = self.lock_state();
        if let Some(conn) = st
            .device_to_conn
            .get(device)
            .and_then(|id| st.connections.get(id))
        {
            conn.outbound.link_health().set_rtt_us(rtt_us);
        }
    }

    /// True when `device` is a local loopback-bound speaker (either currently
    /// connected on loopback or persistently reserved for loopback). Unauthenticated
    /// `lan_gateway_exempt` LAN clients must NEVER access or mutate these devices.
    pub fn device_is_loopback_protected(&self, device: &str) -> bool {
        let st = self.lock_state();
        if st.devices.get(device).is_some_and(|s| s.reserved_loopback) {
            return true;
        }
        st.device_to_conn
            .get(device)
            .and_then(|id| st.connections.get(id))
            .or_else(|| {
                st.devices
                    .get(device)
                    .and_then(|d| st.connections.get(&d.generation))
            })
            .is_some_and(HubState::conn_is_loopback)
    }

    /// True when `device` is served by a non-loopback, unauthenticated gateway
    /// connection (e.g., admitted via `lan_gateway_exempt = true` without a
    /// household Bearer token). Authenticated or loopback gateways return `false`.
    pub fn is_device_lan_exempt(&self, device: &str) -> bool {
        let st = self.lock_state();
        if let Some(conn) = st
            .device_to_conn
            .get(device)
            .and_then(|id| st.connections.get(id))
            .or_else(|| {
                st.devices
                    .get(device)
                    .and_then(|d| st.connections.get(&d.generation))
            })
        {
            return conn.peer_addr.is_some()
                && !HubState::conn_is_loopback(conn)
                && !conn.authenticated;
        }
        if let Some(slot) = st.devices.get(device) {
            return !slot.reserved_loopback && !slot.reserved_authenticated && slot.last_unauth_lan;
        }
        false
    }

    /// True ONLY when `device` is registered on this hub as a known non-loopback
    /// LAN device (`!reserved_loopback` and not served over loopback). Tools
    /// running under unauthenticated `lan_gateway_exempt` chat use this to fail
    /// closed on unknown/offline devices (e.g. an offline loopback speaker looked
    /// up by room name in `device_meta` before its local gateway reconnects).
    pub fn device_is_known_lan_device(&self, device: &str) -> bool {
        let st = self.lock_state();
        let Some(slot) = st.devices.get(device) else {
            return false;
        };
        if slot.reserved_loopback {
            return false;
        }
        !st.device_to_conn
            .get(device)
            .and_then(|id| st.connections.get(id))
            .or_else(|| st.connections.get(&slot.generation))
            .is_some_and(HubState::conn_is_loopback)
    }

    /// All known device ids that are loopback-protected (either persistently
    /// reserved for loopback or currently served on a loopback connection).
    pub fn loopback_protected_devices(&self) -> Vec<String> {
        let st = self.lock_state();
        st.devices
            .iter()
            .filter(|(id, slot)| {
                slot.reserved_loopback
                    || st
                        .device_to_conn
                        .get(*id)
                        .and_then(|cid| st.connections.get(cid))
                        .or_else(|| st.connections.get(&slot.generation))
                        .is_some_and(HubState::conn_is_loopback)
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// True when `device` participates in the fixed household speaker acoustic
    /// domain (loopback speakers, synthetic test devices without `peer_addr`,
    /// and non-mobile fixed gateways). Non-loopback mobile gateways such as
    /// `"android-v2"` are acoustically isolated from household arbitration,
    /// passive presence, sovereignty playback notices, and foreign cues.
    pub fn device_in_household_acoustic_domain(&self, device: &str) -> bool {
        let st = self.lock_state();
        Self::slot_in_household_acoustic_domain(&st, device)
    }

    fn slot_in_household_acoustic_domain(st: &HubState, device: &str) -> bool {
        let conn = st
            .device_to_conn
            .get(device)
            .and_then(|id| st.connections.get(id))
            .or_else(|| {
                st.devices
                    .get(device)
                    .and_then(|d| st.connections.get(&d.generation))
            });
        let is_loopback = match conn {
            Some(c) => c
                .peer_addr
                .is_none_or(|p| crate::net::is_loopback_ip(p.ip())),
            None => st
                .devices
                .get(device)
                .map(|s| s.reserved_loopback || st.connections.is_empty())
                .unwrap_or(true),
        };
        if is_loopback {
            return true;
        }
        let pv = st
            .devices
            .get(device)
            .and_then(|s| s.profile_version.as_deref());
        !Self::is_mobile_profile_version(pv)
    }

    /// Count of online devices belonging to the household acoustic domain.
    pub fn online_household_acoustic_device_count(&self) -> usize {
        let st = self.lock_state();
        st.devices
            .iter()
            .filter(|(id, d)| d.online && Self::slot_in_household_acoustic_domain(&st, id))
            .count()
    }

    /// Resolve an implicit default `audio_out` device when the caller did not
    /// specify a target device. Fails closed when multiple devices are online so
    /// unbound headless callers never silently blast `dot2-d` (`MG-P0-01`).
    pub fn resolve_default_audio_out(&self) -> Result<Option<HelloDevice>, String> {
        let st = self.lock_state();
        let online_count = st.devices.values().filter(|d| d.online).count();
        if online_count > 1 {
            return Err("multiple devices are online; specify target device explicitly".into());
        }
        drop(st);
        Ok(self.primary_audio_out())
    }

    /// Whether `device` is currently online and advertises `cap`.
    pub fn device_online_with_cap(&self, device: &str, cap: &str) -> bool {
        let st = self.lock_state();
        st.devices
            .get(device)
            .is_some_and(|d| d.online && d.descriptor.capabilities.iter().any(|c| c == cap))
    }

    /// Every online device advertising `cap`, preferring loopback speaker gateways
    /// first and then `stable_id`.
    pub fn devices_with_cap(&self, cap: &str) -> Vec<String> {
        let st = self.lock_state();
        let mut devs: Vec<(bool, String)> = st
            .devices
            .values()
            .filter(|d| d.online && d.descriptor.capabilities.iter().any(|c| c == cap))
            .map(|d| {
                let is_loopback = st
                    .connections
                    .get(&d.generation)
                    .is_some_and(HubState::conn_is_loopback);
                (is_loopback, d.descriptor.stable_id.clone())
            })
            .collect();
        devs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        devs.into_iter().map(|(_, id)| id).collect()
    }

    /// The hub's arrival sequence right now. A management command captures
    /// this AFTER sending and then requires a receipt with a greater
    /// sequence — frames that arrived before the command cannot confirm it.
    pub fn frame_seq(&self) -> u64 {
        self.lock_state().frame_seq
    }

    pub fn connected(&self) -> bool {
        !self.lock_state().connections.is_empty()
    }

    pub fn snapshot(&self) -> serde_json::Value {
        let st = self.lock_state();
        let devices: Vec<serde_json::Value> = {
            let mut v: Vec<(bool, &DeviceSlot)> = st
                .devices
                .values()
                .map(|d| {
                    let is_loopback = st
                        .connections
                        .get(&d.generation)
                        .is_some_and(HubState::conn_is_loopback);
                    (is_loopback, d)
                })
                .collect();
            v.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.descriptor.stable_id.cmp(&b.1.descriptor.stable_id))
            });
            v.into_iter()
                .map(|(is_loopback, d)| {
                    let conn_live = st.conn_is_live(d.generation)
                        && st
                            .device_to_conn
                            .get(&d.descriptor.stable_id)
                            .is_none_or(|&owner| owner == d.generation);
                    json!({
                        "stable_id": d.descriptor.stable_id,
                        "model": d.descriptor.model,
                        "firmware": d.descriptor.firmware,
                        "capabilities": d.descriptor.capabilities,
                        "audio_profile": d.descriptor.audio_profile,
                        "wifi_ssid": d.descriptor.wifi_ssid,
                        "online": d.online,
                        "loopback": is_loopback,
                        "generation": d.generation,
                        "last_seq": d.last_seq,
                        "volume": d.volume,
                        "volume_at_ms": d.volume_at_ms,
                        "volume_seq": d.volume_seq,
                        "bluetooth": d.bluetooth.as_ref().map(|bt| json!({
                            "enabled": bt.enabled,
                            "connected": bt.connected,
                            "peer_name": bt.peer_name,
                            "discoverable": bt.discoverable,
                            "source": bt.source,
                            "at_ms": bt.at_ms,
                            "seq": bt.seq,
                        })),
                        "aec_state": match d.aec_enabled {
                            Some(true) => "enabled",
                            Some(false) => "disabled",
                            None => "unknown",
                        },
                        "aec_enabled": d.aec_enabled,
                        "aec_tail_ms": d.aec_tail_ms,
                        "effective_tail_samples": d.aec_tail_samples,
                        "aec_sample_rate": d.aec_sample_rate,
                        "aec_provenance": d.aec_provenance,
                        "profile_version": d.profile_version,
                        "echo_health": d.echo_health,
                        "echo_degraded_ms": d.echo_degraded_ms,
                        "echo_health_reason": d.echo_health_reason,
                        "northbound": super::northbound::NorthboundRecord::snapshot(
                            d.northbound.as_ref(), d.generation,
                            d.online && conn_live),
                        "gateway_boot_id": d.gateway_boot_id,
                        "state_revision": d.state_revision,
                        "capability_fingerprint": d.capability_fingerprint,
                        "config_blocks": d.config_blocks.values().collect::<Vec<_>>(),
                    })
                })
                .collect()
        };
        let mut conns: Vec<(&u64, &ConnSlot)> = st.connections.iter().collect();
        conns.sort_by_key(|(&gen_id, _)| gen_id);
        let connections_json: Vec<serde_json::Value> = conns
            .iter()
            .map(|(&gen_id, c)| {
                let mut devs: Vec<&str> = c.devices.iter().map(String::as_str).collect();
                devs.sort();
                json!({
                    "generation": gen_id,
                    "gateway": c.gateway,
                    "gateway_version": c.gateway_version,
                    "protocol_operating": c.protocol_operating,
                    "peer_addr": c.peer_addr.map(|p| p.to_string()),
                    "authenticated": c.authenticated,
                    "devices": devs,
                })
            })
            .collect();
        let (control_queued, voice_queued, media_queued) =
            st.connections
                .values()
                .fold((0usize, 0usize, 0usize), |(c, v, m), conn| {
                    (
                        c + conn.outbound.queued_control(),
                        v + conn.outbound.queued_voice(),
                        m + conn.outbound.queued_media(),
                    )
                });
        let play_queued = voice_queued + media_queued;
        json!({
            "connected": !st.connections.is_empty(),
            "multi_gateway": true,
            "voice_gateway_open": self.voice_gateway_open(),
            "connection_count": st.connections.len(),
            "connections": connections_json,
            "gateway": st.connected_gateway,
            // v1 mechanism: negotiated link facts + the last link-level
            // error the peer REPORTED (cleared by the next good handshake).
            "gateway_version": st.connected_gateway_version,
            "protocol_operating": st.protocol_operating,
            "protocol_min_accepted": crate::DEVICE_PROTOCOL_MIN_VERSION,
            "protocol_self": crate::DEVICE_PROTOCOL_VERSION,
            "protocol_supported_versions": crate::DEVICE_PROTOCOL_SUPPORTED_VERSIONS,
            "last_link_error": st.last_link_error,
            "generation": st.generation,
            "bind_addr": *crate::lock_or_recover(&self.bind_addr, "hub.bind_addr"),
            "devices": devices,
            "pending_plays": st.pending.len(),
            "active_plays": st.active_plays.len(),
            "pending_stop_sent": st.stop_sent.len(),
            "pending_stop_plays": st.stop_waiters.len(),
            "pending_stop_waiters": st.stop_waiters.values().map(Vec::len).sum::<usize>(),
            "pending_wifi": st.pending_wifi.len(),
            "pending_volume": st.volume_pending.len(),
            "pending_volume_gen": st.volume_pending_gen.len(),
            "outbound_queue": {
                "control_capacity": OUTBOUND_CONTROL_CAP,
                "voice_capacity": OUTBOUND_VOICE_CAP,
                "play_capacity": OUTBOUND_PLAY_CAP,
                "control_queued": control_queued,
                "voice_queued": voice_queued,
                "media_queued": media_queued,
                "play_queued": play_queued,
                "control_high_water": self.transport_tasks.outbound.control_high_water.load(Ordering::SeqCst),
                "voice_high_water": self.transport_tasks.outbound.voice_high_water.load(Ordering::SeqCst),
                "play_high_water": self.transport_tasks.outbound.play_high_water.load(Ordering::SeqCst),
                "control_dropped": self.transport_tasks.outbound.control_dropped.load(Ordering::SeqCst),
                "voice_dropped": self.transport_tasks.outbound.voice_dropped.load(Ordering::SeqCst),
                "play_dropped": self.transport_tasks.outbound.play_dropped.load(Ordering::SeqCst),
            },
            "transport_tasks": self.transport_tasks.snapshot(),
        })
    }

    pub fn device_aec_tails(&self) -> Vec<(String, u32)> {
        let st = self.lock_state();
        st.devices
            .iter()
            .filter_map(|(id, slot)| slot.aec_tail_ms.map(|ms| (id.clone(), ms)))
            .collect()
    }

    pub fn recent(&self, limit: usize) -> Vec<serde_json::Value> {
        let st = self.lock_state();
        st.ring.iter().rev().take(limit).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_audio_meta() -> AudioMeta {
        AudioMeta {
            format: "pcm_s16le".into(),
            sample_rate: 16_000,
            channels: 1,
        }
    }

    #[tokio::test]
    async fn stop_overtaking_queued_playback_discards_stale_frames_and_passes_new_task() {
        let (tx, mut rx) = outbound_channel();

        // Queue stale t1 playback across Voice and Media tiers before Control Stop(t1).
        tx.send_tier(
            OutboundTier::Voice,
            CoreFrame::PlayBegin {
                task_id: "t1".into(),
                device: "dot2-d".into(),
                content_ref: "tts:1".into(),
                audio: test_audio_meta(),
                channel: Some("voice".into()),
                text: None,
                barge_in: None,
            },
        )
        .unwrap();
        tx.send_tier(
            OutboundTier::Voice,
            CoreFrame::PlayChunk {
                task_id: "t1".into(),
                seq: 0,
                audio_b64: "AAAA".into(),
            },
        )
        .unwrap();
        tx.send_tier(
            OutboundTier::Voice,
            CoreFrame::PlayEnd {
                task_id: "t1".into(),
            },
        )
        .unwrap();
        tx.send_tier(
            OutboundTier::Media,
            CoreFrame::Play {
                task_id: "t1".into(),
                device: "dot2-d".into(),
                content_ref: "media:1".into(),
                audio: test_audio_meta(),
                audio_b64: Some("BBBB".into()),
                channel: Some("media".into()),
                text: None,
                simulated_ms: None,
                barge_in: None,
            },
        )
        .unwrap();

        // Queue a new task t2 behind t1 on both Voice and Media tiers.
        tx.send_tier(
            OutboundTier::Voice,
            CoreFrame::PlayBegin {
                task_id: "t2".into(),
                device: "dot2-d".into(),
                content_ref: "tts:2".into(),
                audio: test_audio_meta(),
                channel: Some("voice".into()),
                text: None,
                barge_in: None,
            },
        )
        .unwrap();
        tx.send_tier(
            OutboundTier::Voice,
            CoreFrame::PlayChunk {
                task_id: "t2".into(),
                seq: 0,
                audio_b64: "CCCC".into(),
            },
        )
        .unwrap();
        tx.send_tier(
            OutboundTier::Voice,
            CoreFrame::PlayEnd {
                task_id: "t2".into(),
            },
        )
        .unwrap();

        // Control Stop(t1) overtakes queued playback frames.
        tx.send_tier(
            OutboundTier::Control,
            CoreFrame::Stop {
                task_id: "t1".into(),
                flush: true,
            },
        )
        .unwrap();

        // First emitted frame must be Stop(t1).
        let first = rx.recv().await.unwrap();
        assert!(matches!(first, CoreFrame::Stop { ref task_id, .. } if task_id == "t1"));

        // Subsequent recv() and try_recv() must skip all t1 playback frames and emit t2.
        let second = rx.recv().await.unwrap();
        assert!(
            matches!(second, CoreFrame::PlayBegin { ref task_id, .. } if task_id == "t2"),
            "expected PlayBegin(t2), got {second:?}"
        );
        let third = rx.try_recv().unwrap();
        assert!(
            matches!(third, CoreFrame::PlayChunk { ref task_id, seq: 0, .. } if task_id == "t2"),
            "expected PlayChunk(t2), got {third:?}"
        );
        let fourth = rx.try_recv().unwrap();
        assert!(
            matches!(fourth, CoreFrame::PlayEnd { ref task_id } if task_id == "t2"),
            "expected PlayEnd(t2), got {fourth:?}"
        );
        // No stale Media Play(t1) remains.
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn stop_filtering_works_in_select_path_and_caps_history_at_32() {
        let (tx, mut rx) = outbound_channel();

        // Emit 33 stops; stop-0 should rotate out while stop-1..=stop-32 stay filtered.
        for idx in 0..33 {
            let tid = format!("stop-{idx}");
            tx.send_tier(
                OutboundTier::Control,
                CoreFrame::Stop {
                    task_id: tid.clone(),
                    flush: true,
                },
            )
            .unwrap();
            let got = rx.recv().await.unwrap();
            assert!(matches!(got, CoreFrame::Stop { ref task_id, .. } if task_id == &tid));
        }

        // Duplicate stop-32 should not evict stop-1.
        tx.send_tier(
            OutboundTier::Control,
            CoreFrame::Stop {
                task_id: "stop-32".into(),
                flush: true,
            },
        )
        .unwrap();
        assert!(matches!(
            rx.recv().await.unwrap(),
            CoreFrame::Stop { ref task_id, .. } if task_id == "stop-32"
        ));

        // Spawn a delayed valid voice frame while stale stop-1 sits in voice_rx,
        // and queue a valid frame via async recv() select! path.
        tx.send_tier(
            OutboundTier::Voice,
            CoreFrame::PlayChunk {
                task_id: "stop-1".into(),
                seq: 1,
                audio_b64: "STALE".into(),
            },
        )
        .unwrap();
        // Verify try_recv returns Empty (not stale stop-1) when nothing valid is queued.
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        // Now send stale stop-32 on Media and valid stop-0 (evicted) on Voice, and read via recv().
        let tx_bg = tx.clone();
        tokio::spawn(async move {
            tokio::task::yield_now().await;
            tx_bg
                .send_tier(
                    OutboundTier::Media,
                    CoreFrame::PlayChunk {
                        task_id: "stop-32".into(),
                        seq: 2,
                        audio_b64: "STALE".into(),
                    },
                )
                .unwrap();
            tx_bg
                .send_tier(
                    OutboundTier::Media,
                    CoreFrame::PlayChunk {
                        task_id: "stop-0".into(),
                        seq: 3,
                        audio_b64: "VALID".into(),
                    },
                )
                .unwrap();
        });

        let got = rx.recv().await.unwrap();
        assert!(
            matches!(got, CoreFrame::PlayChunk { ref task_id, seq: 3, .. } if task_id == "stop-0"),
            "expected stop-0 (rotated out of 32-entry history) after skipping stop-32, got {got:?}"
        );
    }

    #[test]
    fn slot_in_household_acoustic_domain_treats_ipv4_mapped_loopback_as_loopback() {
        let hub = DeviceHub::new();
        let (tx, _rx) = outbound_channel();
        {
            let mut st = hub.lock_state();
            st.generation = 1;
            let mut devices = std::collections::HashSet::new();
            devices.insert("phone-loopback".into());
            st.connections.insert(
                1,
                ConnSlot {
                    gateway: "android-gw".into(),
                    gateway_version: None,
                    protocol_operating: crate::DEVICE_PROTOCOL_VERSION,
                    peer_addr: Some("[::ffff:127.0.0.1]:43210".parse().unwrap()),
                    local_addr: None,
                    authenticated: true,
                    devices,
                    outbound: tx,
                    retirement: None,
                },
            );
            st.device_to_conn.insert("phone-loopback".into(), 1);
            st.devices.insert(
                "phone-loopback".into(),
                DeviceSlot {
                    descriptor: HelloDevice {
                        stable_id: "phone-loopback".into(),
                        model: "android".into(),
                        firmware: None,
                        capabilities: vec!["audio_out".into()],
                        audio_profile: "p".into(),
                        wifi_ssid: None,
                        default_kws_threshold: None,
                        default_kws_score: None,
                    },
                    generation: 1,
                    last_seq: 0,
                    online: true,
                    volume: None,
                    volume_at_ms: None,
                    volume_seq: 0,
                    bluetooth: None,
                    aec_enabled: None,
                    aec_tail_ms: None,
                    aec_tail_samples: None,
                    aec_sample_rate: None,
                    aec_provenance: None,
                    profile_version: Some("android-v2".into()),
                    echo_health: None,
                    echo_degraded_ms: None,
                    echo_health_reason: None,
                    northbound: None,
                    gateway_boot_id: None,
                    state_revision: None,
                    capability_fingerprint: None,
                    config_blocks: HashMap::new(),
                    active_kws_generation: None,
                    reserved_loopback: false,
                    reserved_authenticated: false,
                    last_unauth_lan: false,
                },
            );
        }
        assert!(
            hub.device_in_household_acoustic_domain("phone-loopback"),
            "::ffff:127.0.0.1 even with android-v2 profile must be treated as loopback"
        );
    }
}
