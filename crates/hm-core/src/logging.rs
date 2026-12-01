//! Non-panicking tracing writer for embedded speaker deployments.
//!
//! On embedded speakers (e.g. Echo Dot 2 `emOS`), stdout and stderr are
//! redirected (`>> /run/hm-core.log 2>&1`) onto a 4 MiB RAM tmpfs (`/run`).
//! When `/run` fills up (`ENOSPC`) or a pipe closes (`EPIPE`), `tracing-subscriber`'s
//! default `fmt::Layer` logs the write error via `eprintln!`, which itself
//! panics when stderr also hits `ENOSPC` — aborting the active Tokio HTTP or
//! gateway task (blocking OTA snapshots, remote restarts, and LAN gateway
//! handshakes).
//!
//! `LossyWriter` swallows I/O errors from log writes and pairs with
//! `.log_internal_errors(false)` so logging can never panic a runtime task.

use std::io::{self, Write};

use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::util::SubscriberInitExt;

/// `io::Write` wrapper that drops bytes on write/flush errors instead of
/// propagating an `Err` (which would cause `tracing-subscriber` to call
/// `eprintln!` and panic on a full tmpfs).
pub struct LossyWriter<W> {
    inner: W,
}

impl<W> LossyWriter<W> {
    pub fn new(inner: W) -> Self {
        Self { inner }
    }
}

impl<W: Write> Write for LossyWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.inner.write(buf) {
            Ok(0) if !buf.is_empty() => Ok(buf.len()),
            Ok(n) => Ok(n),
            Err(_) => Ok(buf.len()),
        }
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        let _ = self.inner.write_all(buf);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = self.inner.flush();
        Ok(())
    }
}

/// `MakeWriter` adapter wrapping any inner `MakeWriter` in [`LossyWriter`].
#[derive(Clone, Copy, Debug)]
pub struct LossyMakeWriter<M> {
    inner: M,
}

impl<M> LossyMakeWriter<M> {
    pub const fn new(inner: M) -> Self {
        Self { inner }
    }
}

impl<'a, M> MakeWriter<'a> for LossyMakeWriter<M>
where
    M: MakeWriter<'a>,
{
    type Writer = LossyWriter<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        LossyWriter::new(self.inner.make_writer())
    }
}

/// Build the production tracing subscriber backed by a non-panicking writer
/// with explicit ANSI color control.
pub fn build_subscriber_with_ansi<M>(
    make_writer: M,
    filter: tracing_subscriber::EnvFilter,
    ansi: bool,
) -> impl tracing::Subscriber + Send + Sync + 'static
where
    M: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    tracing_subscriber::fmt()
        .with_writer(LossyMakeWriter::new(make_writer))
        .with_ansi(ansi)
        .log_internal_errors(false)
        .with_env_filter(filter)
        .finish()
}

/// Build the production tracing subscriber backed by a non-panicking writer
/// (ANSI disabled by default for non-TTY log sinks).
pub fn build_subscriber<M>(
    make_writer: M,
    filter: tracing_subscriber::EnvFilter,
) -> impl tracing::Subscriber + Send + Sync + 'static
where
    M: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    build_subscriber_with_ansi(make_writer, filter, false)
}

/// Initialize global tracing for `hm-core` using a non-panicking stdout writer
/// (preserving `tracing-log` bridging via `try_init`). ANSI escape sequences
/// are emitted only when stdout is an interactive terminal so redirected log
/// files on `/run/hm-core.log` stay compact and clean.
pub fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "hm_core=info,tower_http=info".into());
    let ansi = std::io::IsTerminal::is_terminal(&io::stdout());
    let _ = build_subscriber_with_ansi(io::stdout, filter, ansi).try_init();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct AlwaysEnospc(Arc<AtomicU64>);

    impl Write for AlwaysEnospc {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(io::Error::from_raw_os_error(28)) // ENOSPC
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::from_raw_os_error(28))
        }
    }

    #[derive(Clone)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn tracing_events_never_panic_when_writer_hits_enospc() {
        let attempts = Arc::new(AtomicU64::new(0));
        let writer = AlwaysEnospc(attempts.clone());
        let sub = build_subscriber(
            move || writer.clone(),
            tracing_subscriber::EnvFilter::new("info"),
        );
        tracing::subscriber::with_default(sub, || {
            tracing::info!("release DB snapshot at /data/hm/data/db-snapshots/test.db");
            tracing::warn!("api_auth_denied");
            tracing::error!("gateway link error");
        });
        assert!(
            attempts.load(Ordering::Relaxed) >= 3,
            "expected at least 3 write attempts hitting ENOSPC without panicking, got {}",
            attempts.load(Ordering::Relaxed)
        );
    }

    #[test]
    fn normal_tracing_writes_pass_through_intact_without_ansi_by_default() {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let sink = SharedBuf(buf.clone());
        let sub = build_subscriber(
            move || sink.clone(),
            tracing_subscriber::EnvFilter::new("info"),
        );
        tracing::subscriber::with_default(sub, || {
            tracing::info!("hello-home-mate-logging");
        });
        let text = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
        assert!(
            text.contains("hello-home-mate-logging"),
            "expected log message in output, got: {text:?}"
        );
        assert!(
            !text.contains('\x1b'),
            "non-TTY subscriber must not emit ANSI escape sequences, got: {text:?}"
        );
    }

    #[test]
    fn explicit_ansi_subscriber_emits_escape_sequences() {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let sink = SharedBuf(buf.clone());
        let sub = build_subscriber_with_ansi(
            move || sink.clone(),
            tracing_subscriber::EnvFilter::new("info"),
            true,
        );
        tracing::subscriber::with_default(sub, || {
            tracing::info!("ansi-enabled-check");
        });
        let text = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
        assert!(text.contains("ansi-enabled-check"));
        assert!(
            text.contains('\x1b'),
            "ANSI-enabled subscriber should emit escape sequences, got: {text:?}"
        );
    }

    #[test]
    fn zero_byte_write_does_not_error_with_write_zero() {
        struct ZeroWriter;
        impl Write for ZeroWriter {
            fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
                Ok(0)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut w = LossyWriter::new(ZeroWriter);
        w.write_all(b"payload")
            .expect("write_all must not fail on Ok(0)");
    }
}
