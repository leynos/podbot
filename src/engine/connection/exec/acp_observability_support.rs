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

/// Strip a leading span scope so event fields are checked separately.
fn strip_span_scope<'line>(line: &'line str, span: &str) -> &'line str {
    let Some((_, after_span)) = line.split_once(span) else {
        return line;
    };
    let Some((_, after_fields)) = after_span.split_once('}') else {
        return line;
    };
    after_fields.strip_prefix(": ").unwrap_or(line)
}

/// Extract the recorded fields from the first span scope on a formatted line.
fn span_fields<'line>(line: &'line str, span: &str) -> Option<&'line str> {
    let (_, after_span) = line.split_once(span)?;
    let (fields, _) = after_span.strip_prefix('{')?.split_once('}')?;
    Some(fields)
}

/// Assert a formatted event line carries its own `container_id` field and,
/// when `span` is supplied, is emitted inside that span.
pub(in crate::engine::connection::exec) fn assert_event_fields(
    logs: &str,
    span: Option<&str>,
    message: &str,
    container_id: &str,
) {
    let Some(line) = logs.lines().find(|candidate| candidate.contains(message)) else {
        panic!("expected diagnostic event `{message}` in: {logs}");
    };
    let event_fields = span.map_or(line, |scope| {
        assert!(
            line.contains(&format!("{scope}{{")),
            "event `{message}` should be emitted inside the {scope} span: {line}"
        );
        strip_span_scope(line, scope)
    });
    assert!(
        event_fields.contains(&format!("container_id={container_id}")),
        "event `{message}` should carry its own container_id field: {line}"
    );
}

/// Assert the `span` itself carries the container identifier as its fields.
pub(in crate::engine::connection::exec) fn assert_span_fields(
    logs: &str,
    span: &str,
    container_id: &str,
) {
    let Some(fields) = logs.lines().find_map(|line| span_fields(line, span)) else {
        panic!("expected {span} span fields in: {logs}");
    };
    assert_eq!(
        fields,
        format!("container_id={container_id}"),
        "span fields should carry the container identifier: {logs}"
    );
}

/// Assert diagnostic output reveals no frame payload text.
pub(in crate::engine::connection::exec) fn assert_no_payload(logs: &str, payload_sentinel: &str) {
    assert!(
        !logs.contains(payload_sentinel),
        "diagnostic output must not reveal frame payload text: {logs}"
    );
}
