//! Unit tests for container exec lifecycle handling.

use std::sync::{Arc, Mutex};

use super::terminal::TerminalSize;
use super::*;
use crate::error::ContainerError;
use rstest::rstest;
mod attached_tests;
mod detached_helpers;
mod detached_tests;
mod error_tests;
mod helpers;
mod lifecycle_helpers;
mod protocol_helpers;
mod protocol_proxy_bdd;
mod proxy_helpers;
mod start_options_tests;
mod validation_tests;
pub(super) use helpers::*;

/// Capture `DEBUG`-level `tracing` output emitted by `run_test`.
///
/// Returns `Result` so callers report capture failures with test-specific
/// context via `.expect(...)`.
pub(super) fn capture_debug_logs(run_test: impl FnOnce()) -> Result<String, String> {
    let buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
    let writer = SharedLogBuffer {
        buffer: Arc::clone(&buffer),
    };
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .without_time()
        .with_ansi(false)
        .with_writer(writer)
        .finish();

    tracing::subscriber::with_default(subscriber, run_test);

    let bytes = buffer
        .lock()
        .map_err(|error| format!("log buffer lock should not be poisoned: {error}"))?
        .clone();
    String::from_utf8(bytes).map_err(|error| format!("logs should be UTF-8: {error}"))
}

#[derive(Clone)]
struct SharedLogBuffer {
    buffer: Arc<Mutex<Vec<u8>>>,
}

impl<'writer> tracing_subscriber::fmt::MakeWriter<'writer> for SharedLogBuffer {
    type Writer = SharedLogWriter;

    fn make_writer(&'writer self) -> Self::Writer {
        SharedLogWriter {
            buffer: Arc::clone(&self.buffer),
        }
    }
}

struct SharedLogWriter {
    buffer: Arc<Mutex<Vec<u8>>>,
}

impl std::io::Write for SharedLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.buffer
            .lock()
            .map_err(|error| std::io::Error::other(format!("log buffer poisoned: {error}")))?
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
