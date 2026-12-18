//! Adversarial async I/O doubles for ACP cancellation and shutdown tests.
//!
//! Provides a scripted host-stdin reader with a deterministic stall checkpoint,
//! a probe writer that observes bytes, write polls, closure, shutdown, and drop,
//! and polling helpers that suspend a future at a known `.await` boundary or
//! wait a bounded real-time interval for a writer drop.

use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Notify;

/// One ordered step produced by [`ScriptedReader`].
pub(in crate::engine::connection::exec) enum ScriptedStep {
    /// Yield these bytes before advancing to the next step.
    Data(Vec<u8>),
    /// Fail once with an `io::Error` of the given kind and marker message.
    Error(io::ErrorKind, &'static str),
}

/// Observer for a [`ScriptedReader`]'s stall checkpoint and drop state.
pub(in crate::engine::connection::exec) struct ScriptedReaderHandle {
    checkpoint: Arc<Notify>,
    dropped: Arc<AtomicBool>,
}

impl ScriptedReaderHandle {
    /// Return the checkpoint notified when the script is exhausted and pending.
    pub(in crate::engine::connection::exec) fn checkpoint(&self) -> &Notify {
        &self.checkpoint
    }

    /// Return an owned handle to the stall checkpoint for async gates.
    pub(in crate::engine::connection::exec) fn checkpoint_owned(&self) -> Arc<Notify> {
        Arc::clone(&self.checkpoint)
    }

    /// Return `true` once the scripted reader has been dropped.
    pub(in crate::engine::connection::exec) fn dropped(&self) -> bool {
        self.dropped.load(Ordering::SeqCst)
    }
}

/// Async reader that yields scripted data and errors, then stalls forever.
///
/// When the script is exhausted, the reader signals its checkpoint and keeps
/// returning [`Poll::Pending`], so tests can deterministically cancel or abort
/// a forwarding task at the first buffering stall.
pub(in crate::engine::connection::exec) struct ScriptedReader {
    steps: VecDeque<ScriptedStep>,
    checkpoint: Arc<Notify>,
    dropped: Arc<AtomicBool>,
}

impl ScriptedReader {
    /// Build a reader and its observable handle from ordered script steps.
    pub(in crate::engine::connection::exec) fn new(
        steps: Vec<ScriptedStep>,
    ) -> (Self, ScriptedReaderHandle) {
        let checkpoint = Arc::new(Notify::new());
        let dropped = Arc::new(AtomicBool::new(false));
        let handle = ScriptedReaderHandle {
            checkpoint: Arc::clone(&checkpoint),
            dropped: Arc::clone(&dropped),
        };
        (
            Self {
                steps: VecDeque::from(steps),
                checkpoint,
                dropped,
            },
            handle,
        )
    }
}

impl ScriptedReader {
    /// Write the next scripted data step into `buf`, or report a scripted
    /// error. Empty data steps are skipped; exhaustion signals the checkpoint.
    fn fill_next_step(&mut self, buf: &mut tokio::io::ReadBuf<'_>) -> Poll<io::Result<()>> {
        loop {
            let Some(step) = self.steps.pop_front() else {
                self.checkpoint.notify_one();
                return Poll::Pending;
            };
            match step {
                ScriptedStep::Error(kind, marker) => {
                    return Poll::Ready(Err(io::Error::new(kind, marker)));
                }
                ScriptedStep::Data(bytes) if bytes.is_empty() => {}
                ScriptedStep::Data(bytes) => return self.fill_data_step(bytes, buf),
            }
        }
    }

    /// Copy as many bytes as fit, keeping any remainder as the next step.
    fn fill_data_step(
        &mut self,
        mut bytes: Vec<u8>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let take = bytes.len().min(buf.remaining());
        let Some(chunk) = bytes.get(..take) else {
            return Poll::Ready(Err(io::Error::other(
                "scripted chunk exceeded available data",
            )));
        };
        buf.put_slice(chunk);
        if take < bytes.len() {
            let rest = bytes.split_off(take);
            self.steps.push_front(ScriptedStep::Data(rest));
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncRead for ScriptedReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        self.fill_next_step(buf)
    }
}

impl Drop for ScriptedReader {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

/// Async reader wrapper that signals once it stalls after yielding data.
///
/// Tests use this to confirm a forwarding task has buffered a partial frame
/// before aborting another task or closing the container input writer. The
/// returned [`Notify`] fires on the first pending read after data arrives.
pub(in crate::engine::connection::exec) struct ObservedReader<R> {
    inner: R,
    checkpoint: Arc<Notify>,
    has_data: bool,
}

impl<R> ObservedReader<R> {
    /// Wrap `inner` and return the post-read stall checkpoint.
    pub(in crate::engine::connection::exec) fn new(inner: R) -> (Self, Arc<Notify>) {
        let checkpoint = Arc::new(Notify::new());
        let reader = Self {
            inner,
            checkpoint: Arc::clone(&checkpoint),
            has_data: false,
        };
        (reader, checkpoint)
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for ObservedReader<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                if buf.filled().len() > before {
                    this.has_data = true;
                }
                Poll::Ready(Ok(()))
            }
            Poll::Pending => {
                if this.has_data {
                    this.checkpoint.notify_one();
                }
                Poll::Pending
            }
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        }
    }
}

/// Whether an [`AdversarialWriter`] accepts writes or suspends them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::engine::connection::exec) enum WriterMode {
    /// Record written bytes and complete every write and flush.
    Accepting,
    /// Record write polls and remain pending without accepting bytes.
    Pending,
    /// Accept at most the given prefix length, then suspend like `Pending`.
    PrefixThenPending(usize),
}

struct AdversarialWriterState {
    mode: WriterMode,
    bytes: Vec<u8>,
    poll_writes: usize,
    shutdown_observed: bool,
    dropped: bool,
    closed: bool,
    pending_waker: Option<Waker>,
}

/// Observable state for an [`AdversarialWriter`].
#[derive(Clone)]
pub(in crate::engine::connection::exec) struct WriterProbe {
    state: Arc<Mutex<AdversarialWriterState>>,
}

impl WriterProbe {
    /// Return a copy of the bytes accepted so far.
    pub(in crate::engine::connection::exec) fn bytes(&self) -> Vec<u8> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .bytes
            .clone()
    }

    /// Return the number of `poll_write` calls observed.
    pub(in crate::engine::connection::exec) fn poll_write_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .poll_writes
    }

    /// Return `true` when `poll_shutdown` has been observed.
    pub(in crate::engine::connection::exec) fn shutdown_observed(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shutdown_observed
    }

    /// Return `true` once the writer has been dropped.
    pub(in crate::engine::connection::exec) fn dropped(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .dropped
    }

    /// Close the writer so writes and flushes fail with `BrokenPipe`.
    ///
    /// Any task suspended in a pending write is woken so it observes closure.
    pub(in crate::engine::connection::exec) fn close(&self) {
        let pending_waker = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
            state.pending_waker.take()
        };
        if let Some(waker) = pending_waker {
            waker.wake();
        }
    }
}

/// Non-cloneable writer double that records bytes, polls, close, shutdown, and
/// drop through a [`WriterProbe`].
pub(in crate::engine::connection::exec) struct AdversarialWriter {
    state: Arc<Mutex<AdversarialWriterState>>,
}

impl AdversarialWriter {
    /// Build a boxed pinned writer and its probe in the requested mode.
    pub(in crate::engine::connection::exec) fn boxed(
        mode: WriterMode,
    ) -> (Pin<Box<dyn AsyncWrite + Send>>, WriterProbe) {
        let state = Arc::new(Mutex::new(AdversarialWriterState {
            mode,
            bytes: Vec::new(),
            poll_writes: 0,
            shutdown_observed: false,
            dropped: false,
            closed: false,
            pending_waker: None,
        }));
        let probe = WriterProbe {
            state: Arc::clone(&state),
        };
        (Box::pin(Self { state }), probe)
    }
}

fn closed_writer_error() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "container input writer closed")
}

impl AsyncWrite for AdversarialWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.poll_writes = state.poll_writes.saturating_add(1);
        if state.closed {
            return Poll::Ready(Err(closed_writer_error()));
        }
        match state.mode {
            WriterMode::Accepting => {
                state.bytes.extend_from_slice(buf);
                Poll::Ready(Ok(buf.len()))
            }
            WriterMode::Pending => {
                state.pending_waker = Some(cx.waker().clone());
                Poll::Pending
            }
            WriterMode::PrefixThenPending(limit) => {
                let remaining = limit.saturating_sub(state.bytes.len());
                if remaining == 0 || buf.is_empty() {
                    state.pending_waker = Some(cx.waker().clone());
                    Poll::Pending
                } else {
                    let take = buf.len().min(remaining);
                    let prefix = buf.get(..take).unwrap_or(buf);
                    state.bytes.extend_from_slice(prefix);
                    Poll::Ready(Ok(take))
                }
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.closed {
            return Poll::Ready(Err(closed_writer_error()));
        }
        match state.mode {
            WriterMode::Accepting => Poll::Ready(Ok(())),
            WriterMode::Pending | WriterMode::PrefixThenPending(_) => {
                state.pending_waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shutdown_observed = true;
        Poll::Ready(Ok(()))
    }
}

impl Drop for AdversarialWriter {
    fn drop(&mut self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .dropped = true;
    }
}

/// Poll `future` exactly once using the current task's context.
///
/// Returns [`Poll::Pending`] when the future suspends at an `.await` point
/// without waiting for that point to become ready.
pub(in crate::engine::connection::exec) async fn poll_once<F>(
    mut future: Pin<&mut F>,
) -> Poll<F::Output>
where
    F: Future + ?Sized,
{
    std::future::poll_fn(move |cx| Poll::Ready(future.as_mut().poll(cx))).await
}

/// Wait a bounded real-time interval for a writer probe to observe its drop.
pub(in crate::engine::connection::exec) async fn wait_for_writer_drop(probe: &WriterProbe) -> bool {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !probe.dropped() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .is_ok()
}
