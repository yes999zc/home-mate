//! Symphonia decoding: an HTTP audio body → mono s16 blocks at the stream's
//! own sample rate.
//!
//! The seam that matters: the async side pulls chunks, the blocking decoder
//! side pulls them through a channel, so a long song costs one block of memory
//! instead of a whole PCM buffer on a small box — and a stop stops reading the
//! response. Nothing here decides WHEN to decode; the session starts one
//! decoder per play and pumps its output.

// --- decoding --------------------------------------------------------------

/// Decoded PCM arriving from the decoder thread.
pub(crate) struct PcmBlock {
    pub(crate) sample_rate: u32,
    pub(crate) pcm: Vec<i16>,
}

/// Maximum PCM sample rate pushed over constrained WAN / VPN / cellular links.
/// Keeping constrained remote media at `<= 24 kHz` cuts uncompressed Base64-JSON
/// wire bandwidth in half (`44.1 kHz` `119.5 KB/s` → `22.05 kHz` `60.6 KB/s`;
/// `48 kHz` → `24 kHz`) so high-RTT cellular/Tailscale links sustain real-time
/// playback with generous headroom while preserving `11–12 kHz` audio bandwidth.
/// Local loopback speakers AND low-RTT home LAN Wi-Fi gateways (`compact_link == false`)
/// always keep native lossless sample rates (`44.1 / 48 kHz`) untouched.
pub(crate) const COMPACT_MEDIA_MAX_RATE_HZ: u32 = 24_000;

/// Compute the power-of-two decimation factor (`1`, `2`, `4`, ...) and output
/// sample rate for a target gateway. Local loopback / healthy LAN VOD playback
/// passes `compact_media = false` and keeps `(1, native_rate)`, while
/// constrained WAN/VPN links and live radio streams (`is_live`) pass
/// `compact_media = true` to decimate `44.1 kHz -> 22.05 kHz` / `48 kHz -> 24 kHz`.
pub(crate) fn select_media_decimation(native_rate: u32, compact_media: bool) -> (usize, u32) {
    if !compact_media || native_rate <= COMPACT_MEDIA_MAX_RATE_HZ {
        return (1, native_rate);
    }
    let mut factor: usize = 1;
    let mut out_rate = native_rate;
    while out_rate > COMPACT_MEDIA_MAX_RATE_HZ {
        let next = out_rate / 2;
        if next < 8_000 {
            break;
        }
        factor *= 2;
        out_rate = next;
    }
    (factor, out_rate)
}

/// Stateful boxcar-averaging integer decimator with carry across `PcmBlock`
/// boundaries so odd-length decoded frames never drop samples or click.
pub(crate) struct PcmDecimator {
    factor: usize,
    carry: Vec<i16>,
}

impl PcmDecimator {
    pub(crate) fn new(factor: usize) -> Self {
        let factor = factor.max(1);
        Self {
            factor,
            carry: Vec::with_capacity(factor),
        }
    }

    pub(crate) fn push_into(&mut self, input: &[i16], out: &mut Vec<i16>) {
        if self.factor <= 1 {
            out.extend_from_slice(input);
            return;
        }
        let f = self.factor;
        let mut idx = 0usize;
        if !self.carry.is_empty() {
            let need = f - self.carry.len();
            if input.len() < need {
                self.carry.extend_from_slice(input);
                return;
            }
            let mut sum: i32 = self.carry.iter().map(|&s| s as i32).sum();
            for &s in &input[..need] {
                sum += s as i32;
            }
            out.push((sum / f as i32) as i16);
            self.carry.clear();
            idx = need;
        }
        let rem = &input[idx..];
        let full = rem.len() / f;
        out.reserve(full);
        for chunk in rem[..full * f].chunks_exact(f) {
            let sum: i32 = chunk.iter().map(|&s| s as i32).sum();
            out.push((sum / f as i32) as i16);
        }
        let tail = &rem[full * f..];
        if !tail.is_empty() {
            self.carry.extend_from_slice(tail);
        }
    }

    pub(crate) fn flush_into(&mut self, out: &mut Vec<i16>) {
        if !self.carry.is_empty() {
            let sum: i32 = self.carry.iter().map(|&s| s as i32).sum();
            out.push((sum / self.carry.len() as i32) as i16);
            self.carry.clear();
        }
    }
}

/// Cooperative, cancel-safe cancellation token for the music HTTP reader and
/// blocking decoder thread, backed by `tokio::sync::watch` so `.cancelled()`
/// never misses an edge inside `tokio::select!`.
#[derive(Clone)]
pub(crate) struct DecoderCancel {
    tx: std::sync::Arc<tokio::sync::watch::Sender<bool>>,
    rx: tokio::sync::watch::Receiver<bool>,
}

pub(crate) struct DecoderCancelGuard {
    cancel: DecoderCancel,
}

impl Drop for DecoderCancelGuard {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl DecoderCancel {
    pub(crate) fn new() -> Self {
        let (tx, rx) = tokio::sync::watch::channel(false);
        Self {
            tx: std::sync::Arc::new(tx),
            rx,
        }
    }

    pub(crate) fn cancel(&self) {
        let _ = self.tx.send(true);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }

    pub(crate) async fn cancelled(&mut self) {
        let _ = self.rx.wait_for(|&v| v).await;
    }

    pub(crate) fn drop_guard(&self) -> DecoderCancelGuard {
        DecoderCancelGuard {
            cancel: self.clone(),
        }
    }
}

/// A `Read` over the HTTP body: the async side pulls chunks, this side blocks
/// on them. That single seam keeps a 4-minute song at one block of memory
/// instead of a 46 MB PCM buffer on a box with 482 MB of RAM, and it gives the
/// decoder natural backpressure (a stop stops reading the response).
struct ChannelReader {
    rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    cancel: DecoderCancel,
    out_closed: tokio::sync::mpsc::Sender<PcmBlock>,
    buf: Vec<u8>,
    pos: usize,
}

impl std::io::Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.cancel.is_cancelled() || self.out_closed.is_closed() {
            return Ok(0);
        }
        while self.pos >= self.buf.len() {
            match self.rx.blocking_recv() {
                Some(b) => {
                    if self.cancel.is_cancelled() || self.out_closed.is_closed() {
                        return Ok(0);
                    }
                    self.buf = b;
                    self.pos = 0;
                }
                None => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// Why the decoder pipeline stopped, for the playback-health record
/// (contract v0.33). Two tasks write it — the HTTP reader and the decoder —
/// and the pump reads it when the decoded-PCM channel closes. The pump used to
/// see one bit ("the HTTP body failed"), so a stream that ended early for any
/// other reason was indistinguishable from a track that ran to its real end.
#[derive(Default)]
pub(crate) struct StreamStop {
    /// The SOURCE failed: a body read raised (timeout, reset, truncated
    /// connection). Only this is a play-stopping error.
    errored: std::sync::atomic::AtomicBool,
    /// What ended the stream. The first writer wins, so the cause that started
    /// the shutdown is kept rather than the end-of-stream it produced downstream.
    detail: std::sync::Mutex<Option<String>>,
}

impl StreamStop {
    /// The pump's lock-free poll: did the source fail before the stream ended?
    pub(crate) fn errored(&self) -> bool {
        self.errored.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The source failed. Recorded first, so the end-of-stream it causes in the
    /// decoder cannot overwrite it.
    pub(crate) fn fail(&self, detail: String) {
        self.record(detail, true);
    }

    /// The stream ended for a stated reason that is not a source failure.
    pub(crate) fn ended(&self, detail: impl Into<String>) {
        self.record(detail.into(), false);
    }

    /// What ended the stream, if anything has said so yet.
    pub(crate) fn detail(&self) -> Option<String> {
        self.detail
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn record(&self, detail: String, errored: bool) {
        if let Ok(mut slot) = self.detail.lock() {
            if slot.is_none() {
                *slot = Some(detail);
                if errored {
                    self.errored
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
        }
    }
}

/// Decode an HTTP audio stream into mono s16 blocks at its NATIVE rate (the
/// device resamples to 48 kHz itself, so music keeps its bandwidth — sending
/// 16 kHz here would throw away everything above 8 kHz).
///
/// When `is_live` is true (e.g. `Source::Radio`), relaxes the single-stream
/// bounds to 12 hours / 1 GiB instead of the 20 minute / 256 MiB VOD cap.
#[cfg(test)]
pub(crate) fn spawn_decoder(
    resp: reqwest::Response,
    out: tokio::sync::mpsc::Sender<PcmBlock>,
    is_live: bool,
    stop: std::sync::Arc<StreamStop>,
    cancel: DecoderCancel,
) -> tokio::task::JoinHandle<()> {
    spawn_decoder_with_hint(resp, out, is_live, None, stop, cancel)
}

pub(crate) fn spawn_decoder_with_hint(
    resp: reqwest::Response,
    out: tokio::sync::mpsc::Sender<PcmBlock>,
    is_live: bool,
    uri_hint: Option<String>,
    stop: std::sync::Arc<StreamStop>,
    cancel: DecoderCancel,
) -> tokio::task::JoinHandle<()> {
    let reader_stop = stop.clone();
    let max_encoded_bytes: u64 = if is_live {
        1024 * 1024 * 1024
    } else {
        256 * 1024 * 1024
    };
    let max_seconds: f64 = if is_live { 12.0 * 3600.0 } else { 20.0 * 60.0 };
    let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(8);
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut reader_cancel = cancel.clone();
    let reader_out_closed = out.clone();
    tokio::spawn(async move {
        let mut resp = resp;
        let mut total = 0u64;
        loop {
            let next = tokio::select! {
                biased;
                _ = reader_cancel.cancelled() => {
                    reader_stop.ended("cancelled");
                    break;
                }
                _ = reader_out_closed.closed() => {
                    reader_stop.ended("consumer_closed");
                    break;
                }
                res = resp.chunk() => res,
            };
            match next {
                Ok(Some(b)) => {
                    total += b.len() as u64;
                    if total > max_encoded_bytes {
                        reader_stop.ended("core_limit: encoded_bytes_cap");
                        break;
                    }
                    tokio::select! {
                        biased;
                        _ = reader_cancel.cancelled() => {
                            reader_stop.ended("cancelled");
                            break;
                        }
                        _ = reader_out_closed.closed() => {
                            reader_stop.ended("consumer_closed");
                            break;
                        }
                        res = tx.send(b.to_vec()) => {
                            if res.is_err() {
                                break;
                            }
                        }
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    tracing::warn!(error = %e, "music: stream read failed");
                    reader_stop.fail(format!("source_read_error: {e}"));
                    break;
                }
            }
        }
    });
    tokio::task::spawn_blocking(move || {
        decode_into(rx, content_type, uri_hint, out, max_seconds, stop, cancel)
    })
}

fn audio_extension_from_uri(uri: &str) -> Option<&'static str> {
    let path = reqwest::Url::parse(uri)
        .ok()
        .map(|u| u.path().to_ascii_lowercase())
        .unwrap_or_else(|| uri.to_ascii_lowercase());
    let ext = path.rsplit('.').next()?;
    match ext {
        "flac" => Some("flac"),
        "mp3" => Some("mp3"),
        "wav" | "wave" => Some("wav"),
        "m4a" | "mp4" => Some("m4a"),
        "aac" => Some("aac"),
        _ => None,
    }
}

fn resolve_decoded_sample_rate(spec_rate: u32, container_rate: u32) -> u32 {
    if spec_rate > 0 {
        spec_rate
    } else {
        container_rate
    }
}

fn decode_into(
    rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    content_type: String,
    uri_hint: Option<String>,
    out: tokio::sync::mpsc::Sender<PcmBlock>,
    max_seconds: f64,
    stop: std::sync::Arc<StreamStop>,
    cancel: DecoderCancel,
) {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let reader = ChannelReader {
        rx,
        cancel,
        out_closed: out.clone(),
        buf: Vec::new(),
        pos: 0,
    };
    // ReadOnlySource adapts a plain Read into a (non-seekable) MediaSource:
    // a live HTTP body cannot seek, and both mp3 and flac decode forward.
    let source = symphonia::core::io::ReadOnlySource::new(reader);
    let mss = MediaSourceStream::new(Box::new(source), Default::default());
    let mut hint = Hint::new();
    if !content_type.is_empty() {
        let mime = content_type.split(';').next().unwrap_or("").trim();
        if !mime.is_empty() {
            hint.mime_type(mime);
        }
    }
    if content_type.contains("flac") {
        hint.with_extension("flac");
    } else if content_type.contains("mpeg") || content_type.contains("mp3") {
        hint.with_extension("mp3");
    } else if content_type.contains("mp4") || content_type.contains("m4a") {
        hint.with_extension("m4a");
    } else if content_type.contains("aac") {
        hint.with_extension("aac");
    } else if content_type.contains("wav") {
        hint.with_extension("wav");
    } else if let Some(ext) = uri_hint.as_deref().and_then(audio_extension_from_uri) {
        hint.with_extension(ext);
    }
    let probed = match symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    ) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(error = %e, "music: cannot probe the stream");
            stop.ended(format!("probe_error: {e}"));
            return;
        }
    };
    let mut format = probed.format;
    let Some(track) = format.default_track().cloned() else {
        tracing::warn!("music: stream has no audio track");
        stop.ended("no_audio_track");
        return;
    };
    let params = track.codec_params.clone();
    let container_rate = params.sample_rate.unwrap_or(44_100);
    let mut decoder = match symphonia::default::get_codecs()
        .make(&params, &DecoderOptions::default())
    {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!(error = %e, rate = container_rate, "music: no decoder for this stream");
            stop.ended(format!("no_decoder: {e}"));
            return;
        }
    };
    let mut decoded_seconds = 0f64;
    let mut logged_rate_mismatch = false;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            // EOF or a truncated stream: what we have is real. A non-seekable
            // body cannot tell the two apart, and a source read failure has
            // already been recorded as such by the reader.
            Err(e) => {
                stop.ended(format!("end_of_stream: {e}"));
                break;
            }
        };
        if packet.track_id() != track.id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(a) => a,
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(e) => {
                stop.ended(format!("decoder_error: {e}"));
                break;
            }
        };
        let spec = *audio.spec();
        // HE-AAC (SBR) `.m4a` streams declare the doubled output rate (e.g.
        // 44100 Hz) in the MP4 `mp4a` container box while `symphonia-codec-aac`
        // skips SBR and decodes the core AAC-LC layer at half rate (22050 Hz).
        // Always tag PCM blocks with `spec.rate` (the decoder's actual output
        // sample rate) rather than the container header so playback runs at 1.0x.
        let rate = resolve_decoded_sample_rate(spec.rate, container_rate);
        if !logged_rate_mismatch && rate != container_rate {
            tracing::info!(
                container_rate,
                decoded_rate = rate,
                "music: decoded sample rate differs from container header; using decoder rate"
            );
            logged_rate_mismatch = true;
        }
        let channels = spec.channels.count().max(1);
        let mut buf = SampleBuffer::<i16>::new(audio.capacity() as u64, spec);
        buf.copy_interleaved_ref(audio);
        let interleaved = buf.samples();
        let mut mono: Vec<i16> = Vec::with_capacity(interleaved.len() / channels);
        if channels == 1 {
            mono.extend_from_slice(interleaved);
        } else {
            for frame in interleaved.chunks_exact(channels) {
                let sum: i32 = frame.iter().map(|&s| s as i32).sum();
                mono.push((sum / channels as i32) as i16);
            }
        }
        if mono.is_empty() {
            continue;
        }
        decoded_seconds += mono.len() as f64 / rate as f64;
        if decoded_seconds > max_seconds {
            tracing::warn!("music: stream longer than the decode cap, stopping");
            stop.ended("core_limit: decode_seconds_cap");
            break;
        }
        if out
            .blocking_send(PcmBlock {
                sample_rate: rate,
                pcm: mono,
            })
            .is_err()
        {
            return; // consumer gone: the play was stopped
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    // Real 0.06s HE-AAC (SBR) `.m4a` fixture (1,705 bytes):
    // MP4 `mp4a` container box declares 44,100 Hz, while the `esds`
    // AudioSpecificConfig core AAC-LC layer is 22,050 Hz with SBR extension.
    const HE_AAC_44K_CONTAINER_22K_CORE_M4A_B64: &str = concat!(
        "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",
    );

    #[test]
    fn resolve_decoded_sample_rate_prefers_decoder_rate_and_falls_back_on_zero() {
        assert_eq!(resolve_decoded_sample_rate(22_050, 44_100), 22_050);
        assert_eq!(resolve_decoded_sample_rate(48_000, 48_000), 48_000);
        assert_eq!(resolve_decoded_sample_rate(0, 44_100), 44_100);
    }

    #[test]
    fn he_aac_m4a_uses_decoder_core_sample_rate_not_container_header() {
        let m4a = base64::engine::general_purpose::STANDARD
            .decode(HE_AAC_44K_CONTAINER_22K_CORE_M4A_B64)
            .expect("valid base64 fixture");

        // Confirm the fixture reproduces the real-world mismatch: MP4 container
        // `codec_params.sample_rate` claims 44,100 Hz while symphonia-codec-aac
        // decodes the core layer at 22,050 Hz.
        {
            use symphonia::core::formats::FormatOptions;
            use symphonia::core::io::MediaSourceStream;
            use symphonia::core::meta::MetadataOptions;
            use symphonia::core::probe::Hint;

            let mut hint = Hint::new();
            hint.mime_type("audio/mp4").with_extension("m4a");
            let mss = MediaSourceStream::new(
                Box::new(std::io::Cursor::new(m4a.clone())),
                Default::default(),
            );
            let probed = symphonia::default::get_probe()
                .format(
                    &hint,
                    mss,
                    &FormatOptions::default(),
                    &MetadataOptions::default(),
                )
                .expect("probe m4a");
            let track = probed.format.default_track().expect("audio track");
            assert_eq!(
                track.codec_params.sample_rate,
                Some(44_100),
                "fixture mp4a box must declare 44,100 Hz"
            );
        }

        let (in_tx, in_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(4);
        let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<PcmBlock>(16);
        in_tx.try_send(m4a).unwrap();
        drop(in_tx);

        let stop = std::sync::Arc::new(StreamStop::default());
        decode_into(
            in_rx,
            "audio/mp4".to_string(),
            None,
            out_tx,
            60.0,
            stop.clone(),
            DecoderCancel::new(),
        );

        let mut blocks = Vec::new();
        while let Ok(block) = out_rx.try_recv() {
            blocks.push(block);
        }
        assert!(!blocks.is_empty(), "HE-AAC fixture must produce PCM blocks");
        for block in &blocks {
            assert_eq!(
                block.sample_rate, 22_050,
                "HE-AAC core PCM must be tagged at 22,050 Hz (not 44,100 Hz 2x speed)"
            );
            assert!(!block.pcm.is_empty());
        }
        // The playback-health record must say the fixture ran to its end, and a
        // clean end is not a source failure.
        let end = stop
            .detail()
            .expect("a finished stream states why it ended");
        assert!(end.starts_with("end_of_stream:"), "unexpected end: {end}");
        assert!(!stop.errored(), "a clean end is not a source error");
    }

    #[test]
    fn stream_stop_keeps_the_first_cause_and_flags_only_source_errors() {
        let stop = StreamStop::default();
        assert!(stop.detail().is_none(), "nothing ended the stream yet");
        assert!(!stop.errored());

        stop.ended("end_of_stream: EOF");
        stop.fail("source_read_error: timed out".to_string());
        assert_eq!(stop.detail().as_deref(), Some("end_of_stream: EOF"));
        assert!(!stop.errored(), "a non-source end never becomes an error");

        let stop = StreamStop::default();
        stop.fail("source_read_error: connection reset".to_string());
        stop.ended("end_of_stream: EOF");
        assert_eq!(
            stop.detail().as_deref(),
            Some("source_read_error: connection reset")
        );
        assert!(stop.errored());
    }

    #[test]
    fn undecodable_bytes_state_why_no_audio_came_out() {
        // An HTML error page: the probe fails, no block is produced, and the
        // record says "probe_error" instead of an unexplained empty stream.
        let (in_tx, in_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(4);
        let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<PcmBlock>(16);
        in_tx
            .try_send(b"<html><body>404</body></html>".to_vec())
            .unwrap();
        drop(in_tx);
        let stop = std::sync::Arc::new(StreamStop::default());
        decode_into(
            in_rx,
            "text/html".to_string(),
            None,
            out_tx,
            60.0,
            stop.clone(),
            DecoderCancel::new(),
        );
        assert!(out_rx.try_recv().is_err(), "an error page yields no PCM");
        let end = stop.detail().expect("the rejection is recorded");
        assert!(end.starts_with("probe_error:"), "unexpected end: {end}");
        assert!(
            !stop.errored(),
            "the source answered; the body was not audio"
        );
    }

    async fn spawn_stalling_http_response() -> (
        reqwest::Response,
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local listener");
        let addr = listener.local_addr().expect("listener addr");
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf).await;
            let _ = sock
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nTransfer-Encoding: chunked\r\n\r\n",
                )
                .await;
            let _ = sock.flush().await;
            // Hold the TCP socket open indefinitely without sending any body chunks.
            let _ = shutdown_rx.await;
        });
        let resp = reqwest::Client::new()
            .get(format!("http://{addr}/stalled.mp3"))
            .send()
            .await
            .expect("stalling HTTP response headers");
        (resp, shutdown_tx, server)
    }

    #[tokio::test]
    async fn spawn_decoder_exits_promptly_on_cancellation_when_http_body_stalls() {
        let (resp, _shutdown_tx, server) = spawn_stalling_http_response().await;
        let (out_tx, _out_rx) = tokio::sync::mpsc::channel::<PcmBlock>(8);
        let stop = std::sync::Arc::new(StreamStop::default());
        let cancel = DecoderCancel::new();

        let decoder = spawn_decoder(resp, out_tx, false, stop.clone(), cancel.clone());
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        cancel.cancel();

        tokio::time::timeout(std::time::Duration::from_secs(2), decoder)
            .await
            .expect("spawn_decoder must exit promptly when cancelled despite stalled HTTP stream")
            .expect("decoder task must not panic");
        assert!(
            !stop.errored(),
            "cancellation must not call reader_stop.fail"
        );
        assert_eq!(stop.detail().as_deref(), Some("cancelled"));
        server.abort();
    }

    #[tokio::test]
    async fn spawn_decoder_exits_promptly_when_consumer_rx_is_dropped_while_http_body_stalls() {
        let (resp, _shutdown_tx, server) = spawn_stalling_http_response().await;
        let (out_tx, out_rx) = tokio::sync::mpsc::channel::<PcmBlock>(8);
        let stop = std::sync::Arc::new(StreamStop::default());
        let cancel = DecoderCancel::new();

        let decoder = spawn_decoder(resp, out_tx, false, stop.clone(), cancel);
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        drop(out_rx);

        tokio::time::timeout(std::time::Duration::from_secs(2), decoder)
            .await
            .expect(
                "spawn_decoder must exit promptly when rx is dropped despite stalled HTTP stream",
            )
            .expect("decoder task must not panic");
        assert!(!stop.errored(), "rx drop must not call reader_stop.fail");
        assert_eq!(stop.detail().as_deref(), Some("consumer_closed"));
        server.abort();
    }
}
