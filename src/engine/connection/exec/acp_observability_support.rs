//! Scoped tracing and metrics capture helpers for ACP observability tests.
//!
//! Provides in-memory `tracing` writers, dispatch builders, recorded-metrics
//! wrappers and field assertions so ACP observability tests share one set of
//! capture primitives.

use std::future::Future;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use tracing::instrument::WithSubscriber;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::FmtSpan;

use crate::github::test_support::RecordingMetrics;

/// Thread-safe in-memory writer that captures `tracing` output for a scoped
/// subscriber without installing any process-global subscriber.
#[derive(Clone, Default)]
pub(in crate::engine::connection::exec) struct SharedLogBuffer {
    buffer: Arc<Mutex<Vec<u8>>>,
}

impl SharedLogBuffer {
    /// Create an empty log buffer.
    pub(in crate::engine::connection::exec) fn new() -> Self {
        Self::default()
    }

    /// Return the captured log output as UTF-8 text.
    #[must_use]
    pub(in crate::engine::connection::exec) fn contents(&self) -> String {
        let bytes = self
            .buffer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl<'writer> MakeWriter<'writer> for SharedLogBuffer {
    type Writer = SharedLogWriter;

    fn make_writer(&'writer self) -> Self::Writer {
        SharedLogWriter {
            buffer: Arc::clone(&self.buffer),
        }
    }
}

/// Writer handed out by [`SharedLogBuffer`] for each tracing format call.
pub(in crate::engine::connection::exec) struct SharedLogWriter {
    buffer: Arc<Mutex<Vec<u8>>>,
}

impl io::Write for SharedLogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buffer
            .lock()
            .map_err(|error| io::Error::other(format!("log buffer poisoned: {error}")))?
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Build a DEBUG-level `tracing` dispatch that writes to `log_buffer` without
/// ANSI colour or timestamps and includes span names and fields.
pub(in crate::engine::connection::exec) fn debug_tracing_dispatch(
    log_buffer: SharedLogBuffer,
) -> tracing::Dispatch {
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .without_time()
        .with_span_events(FmtSpan::NEW | FmtSpan::CLOSE)
        .with_writer(log_buffer)
        .finish();
    tracing::Dispatch::new(subscriber)
}

/// Attach `dispatch` to every poll of `future`.
pub(in crate::engine::connection::exec) fn with_debug_tracing<F>(
    future: F,
    dispatch: tracing::Dispatch,
) -> impl Future<Output = F::Output>
where
    F: Future,
{
    future.with_subscriber(dispatch)
}

/// Record metrics into `recorder` on every poll of `future`.
pub(in crate::engine::connection::exec) fn with_recorded_metrics<F>(
    future: F,
    recorder: RecordingMetrics,
) -> impl Future<Output = F::Output>
where
    F: Future,
{
    let mut pinned = Box::pin(future);
    std::future::poll_fn(move |cx| {
        metrics::with_local_recorder(&recorder, || pinned.as_mut().poll(cx))
    })
}
