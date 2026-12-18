//! ACP initialization frame rewriting for protocol-mode stdin forwarding.
//!
//! ## Concurrency model
//!
//! Each protocol session runs its own independent forwarding task on a single
//! Tokio task. The `BufReader` wrapping host stdin is owned exclusively by that
//! task and is never shared across tasks or threads. All state is stack-local or
//! moved into the task at spawn time, so there are no shared-mutable references
//! and no synchronization primitives are required. If the forwarding task is
//! cancelled at an `await` point the `BufReader` and container input writer are
//! both dropped, releasing the underlying pipe handles cleanly.

use std::io;
use std::pin::Pin;

use ortho_config::serde_json;
#[cfg(test)]
use ortho_config::serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt};

use super::acp_mask::{MaskDecision, MaskFailure, mask_acp_initialize_frame};
use super::acp_metrics::InitialFrameOutcome;
use super::protocol::STDIN_BUFFER_CAPACITY;

/// Upper bound on the number of bytes buffered while searching for the first
/// ACP frame. Frames that exceed this limit are forwarded as-is without
/// attempting JSON rewriting.
pub(super) const MAX_FIRST_FRAME_BYTES: usize = STDIN_BUFFER_CAPACITY;
/// Decision produced by each iteration of the first-frame scanning loop.
enum InitialFrameAction {
    /// Keep reading; the complete first frame has not yet been buffered.
    Continue,
    /// A complete frame was buffered; rewrite it before forwarding.
    ForwardMasked,
    /// Forward the buffered bytes unchanged for the given reason.
    ForwardUnchanged(ForwardUnchangedReason),
}

/// Reason why the first ACP frame is forwarded without capability rewriting.
#[derive(Clone, Copy)]
enum ForwardUnchangedReason {
    /// The bounded reader reached [`MAX_FIRST_FRAME_BYTES`] without finding a
    /// newline, so it stopped without waiting for another byte.
    MaximumSizeReached,
    /// Host stdin reached EOF before a newline-delimited frame was complete.
    EofBeforeNewline,
}

/// Callback invoked once for each inspected first-frame decision.
///
/// Production passes [`super::acp_metrics::record_initial_frame_outcome`], and
/// tests pass the same function while a scoped local recorder is active.
pub(super) type OutcomeRecorder = fn(InitialFrameOutcome);

impl ForwardUnchangedReason {
    /// Return the bounded metric outcome for this unchanged-frame reason.
    const fn outcome(self) -> InitialFrameOutcome {
        match self {
            Self::MaximumSizeReached => InitialFrameOutcome::Oversized,
            Self::EofBeforeNewline => InitialFrameOutcome::EofBeforeNewline,
        }
    }
}

/// Forwarding metadata shared by the first-frame forwarding boundaries.
#[derive(Clone, Copy)]
pub(super) struct ForwardingContext<'a> {
    /// Target container identifier recorded in diagnostics and spans.
    pub(super) container_id: &'a str,
    /// Callback invoked once with the decision made for the first frame.
    pub(super) record_outcome: OutcomeRecorder,
}

impl<'a> ForwardingContext<'a> {
    /// Construct forwarding metadata for a first-frame boundary.
    pub(super) const fn new(container_id: &'a str, record_outcome: OutcomeRecorder) -> Self {
        Self {
            container_id,
            record_outcome,
        }
    }
}

/// Reads the first newline-delimited ACP frame from `buffered_stdin`, rewrites
/// it by removing masked capabilities, and writes the result to `input`.
///
/// `container_id` identifies the target container in masking diagnostics.
/// `record_outcome` receives the single decision made while inspecting the
/// frame. If [`MAX_FIRST_FRAME_BYTES`] bytes are buffered without a newline,
/// or if EOF is reached first, the buffered bytes are forwarded unchanged.
#[tracing::instrument(
    name = "acp_initial_frame",
    level = "debug",
    skip_all,
    fields(container_id = %container_id)
)]
pub(super) async fn forward_initial_acp_frame_async<HostStdin>(
    buffered_stdin: &mut tokio::io::BufReader<HostStdin>,
    input: &mut Pin<Box<dyn AsyncWrite + Send>>,
    container_id: &str,
    record_outcome: OutcomeRecorder,
) -> io::Result<()>
where
    HostStdin: AsyncRead + Unpin,
{
    let context = ForwardingContext::new(container_id, record_outcome);
    let decision = read_and_mask_initial_acp_frame(buffered_stdin, context.container_id).await?;
    record_and_write_decision(input, context, &decision).await
}

/// Record the single decision outcome and write the decided bytes to `input`.
async fn record_and_write_decision(
    input: &mut Pin<Box<dyn AsyncWrite + Send>>,
    context: ForwardingContext<'_>,
    decision: &MaskDecision,
) -> io::Result<()> {
    (context.record_outcome)(decision.outcome);
    input.write_all(&decision.bytes).await
}

/// Rewrites and forwards the first ACP frame using the supplied serializer.
///
/// `serialize` is a narrow seam so tests can exercise serialization-failure
/// diagnostics and counting at this forwarding boundary while production
/// passes `serde_json::to_vec`.
#[cfg(test)]
#[tracing::instrument(
    name = "acp_initial_frame",
    level = "debug",
    skip_all,
    fields(container_id = %context.container_id)
)]
pub(super) async fn forward_initial_acp_frame_with_serializer<HostStdin, F>(
    buffered_stdin: &mut tokio::io::BufReader<HostStdin>,
    input: &mut Pin<Box<dyn AsyncWrite + Send>>,
    context: ForwardingContext<'_>,
    serialize: F,
) -> io::Result<()>
where
    HostStdin: AsyncRead + Unpin,
    F: FnOnce(&Value) -> Result<Vec<u8>, serde_json::Error>,
{
    let decision = read_and_mask_initial_acp_frame_with_serializer(
        buffered_stdin,
        context.container_id,
        serialize,
    )
    .await?;
    record_and_write_decision(input, context, &decision).await
}

/// Reads the first newline-delimited ACP frame from `buffered_stdin` and
/// returns the decision describing the bytes that the protocol session should
/// forward to the container, applying capability masking when the frame is a
/// recognized `initialize` request.
///
/// `container_id` identifies the target container in masking diagnostics. The
/// pure masker decides the outcome; this boundary emits its debug diagnostic
/// and returns the decision for the forwarding caller to count.
/// If [`MAX_FIRST_FRAME_BYTES`] bytes are buffered without a newline, or if EOF
/// is reached first, the buffered bytes are returned unchanged so the caller
/// can forward them verbatim.
pub(super) async fn read_and_mask_initial_acp_frame<HostStdin>(
    buffered_stdin: &mut tokio::io::BufReader<HostStdin>,
    container_id: &str,
) -> io::Result<MaskDecision>
where
    HostStdin: AsyncRead + Unpin,
{
    read_and_mask_initial_acp_frame_with_decider(
        buffered_stdin,
        container_id,
        mask_acp_initialize_frame,
    )
    .await
}

/// Read, diagnose, and decide the first ACP frame using `serialize`.
///
/// The serializer seam keeps the masker pure while allowing boundary tests to
/// inject a serialization failure and verify its diagnostic and counted
/// outcome.
#[cfg(test)]
pub(super) async fn read_and_mask_initial_acp_frame_with_serializer<HostStdin, F>(
    buffered_stdin: &mut tokio::io::BufReader<HostStdin>,
    container_id: &str,
    serialize: F,
) -> io::Result<MaskDecision>
where
    HostStdin: AsyncRead + Unpin,
    F: FnOnce(&Value) -> Result<Vec<u8>, serde_json::Error>,
{
    read_and_mask_initial_acp_frame_with_decider(buffered_stdin, container_id, |frame| {
        super::acp_mask::mask_acp_initialize_frame_with_serializer(frame, serialize)
    })
    .await
}

/// Read and diagnose the first ACP frame, using `decide` for its mask decision.
async fn read_and_mask_initial_acp_frame_with_decider<HostStdin, M>(
    buffered_stdin: &mut tokio::io::BufReader<HostStdin>,
    container_id: &str,
    decide: M,
) -> io::Result<MaskDecision>
where
    HostStdin: AsyncRead + Unpin,
    M: FnOnce(&[u8]) -> MaskDecision,
{
    let mut first_frame = Vec::new();
    loop {
        match next_initial_frame_action(buffered_stdin, &mut first_frame).await? {
            InitialFrameAction::Continue => {}
            InitialFrameAction::ForwardUnchanged(reason) => {
                log_unmodified_forwarding(reason, first_frame.len(), container_id);
                return Ok(MaskDecision::unchanged(first_frame, reason.outcome()));
            }
            InitialFrameAction::ForwardMasked => {
                let decision = decide(&first_frame);
                log_masking_decision(&decision, &first_frame, container_id);
                return Ok(decision);
            }
        }
    }
}
/// Read the next chunk into `first_frame` and decide how to proceed.
async fn next_initial_frame_action<HostStdin>(
    buffered_stdin: &mut tokio::io::BufReader<HostStdin>,
    first_frame: &mut Vec<u8>,
) -> io::Result<InitialFrameAction>
where
    HostStdin: AsyncRead + Unpin,
{
    if first_frame.len() == MAX_FIRST_FRAME_BYTES {
        return Ok(InitialFrameAction::ForwardUnchanged(
            ForwardUnchangedReason::MaximumSizeReached,
        ));
    }

    let (bytes_to_consume, has_complete_frame) =
        read_next_bounded_frame_chunk(buffered_stdin, first_frame).await?;
    if bytes_to_consume == 0 {
        return Ok(InitialFrameAction::ForwardUnchanged(
            ForwardUnchangedReason::EofBeforeNewline,
        ));
    }

    buffered_stdin.consume(bytes_to_consume);
    Ok(if has_complete_frame {
        InitialFrameAction::ForwardMasked
    } else {
        InitialFrameAction::Continue
    })
}

/// Emit a debug trace for a frame forwarded without rewriting.
fn log_unmodified_forwarding(reason: ForwardUnchangedReason, bytes: usize, container_id: &str) {
    match reason {
        ForwardUnchangedReason::MaximumSizeReached => {
            log_maximum_size_reached(bytes, container_id);
        }
        ForwardUnchangedReason::EofBeforeNewline => {
            log_eof_before_newline(bytes, container_id);
        }
    }
}

/// Emit a debug trace when the first frame reached the size limit.
fn log_maximum_size_reached(bytes: usize, container_id: &str) {
    tracing::debug!(
        container_id = %container_id,
        bytes,
        "ACP first frame reached maximum size; forwarding without rewrite"
    );
}

/// Emit a debug trace when EOF was reached before a newline was found.
fn log_eof_before_newline(bytes: usize, container_id: &str) {
    tracing::debug!(
        container_id = %container_id,
        bytes,
        "ACP stdin reached EOF before newline; forwarding without rewrite"
    );
}

/// Emit the pure-logging diagnostic corresponding to a masking decision.
fn log_masking_decision(decision: &MaskDecision, first_frame: &[u8], container_id: &str) {
    match (&decision.failure, decision.outcome) {
        (Some(MaskFailure::Deserialization(error)), _) => {
            log_frame_deserialization_failure(error, container_id);
        }
        (Some(MaskFailure::Serialization(error)), _) => {
            log_frame_serialization_failure(error, container_id);
        }
        (None, InitialFrameOutcome::NotMaskable) => log_unmaskable_frame(container_id),
        (None, InitialFrameOutcome::Masked) => {
            log_masked_frame_forwarded(&decision.bytes, first_frame, container_id);
        }
        (
            None,
            InitialFrameOutcome::DeserializationFailed
            | InitialFrameOutcome::SerializationFailed
            | InitialFrameOutcome::Oversized
            | InitialFrameOutcome::EofBeforeNewline,
        ) => {}
    }
}

/// Emit a debug trace when the first frame was masked before forwarding.
fn log_masked_frame_forwarded(masked_frame: &[u8], first_frame: &[u8], container_id: &str) {
    if masked_frame != first_frame {
        tracing::debug!(
            container_id = %container_id,
            "ACP initialize frame masked and forwarded"
        );
    }
}

/// Fill the internal buffer and copy up to the size limit into `first_frame`.
/// Returns `(bytes_consumed, has_complete_frame)`.
async fn read_next_bounded_frame_chunk<HostStdin>(
    buffered_stdin: &mut tokio::io::BufReader<HostStdin>,
    first_frame: &mut Vec<u8>,
) -> io::Result<(usize, bool)>
where
    HostStdin: AsyncRead + Unpin,
{
    let buffered = buffered_stdin.fill_buf().await?;
    if buffered.is_empty() {
        return Ok((0, false));
    }

    let remaining_capacity = MAX_FIRST_FRAME_BYTES.saturating_sub(first_frame.len());
    let bytes_to_scan = buffered.len().min(remaining_capacity);
    let newline_offset = buffered
        .get(..bytes_to_scan)
        .and_then(|bytes| bytes.iter().position(|byte| *byte == b'\n'));
    let bytes_to_consume = newline_offset.map_or(bytes_to_scan, |offset| offset + 1);
    let Some(bytes) = buffered.get(..bytes_to_consume) else {
        return Err(io::Error::other(
            "buffered stdin slice exceeded available input",
        ));
    };
    first_frame.extend_from_slice(bytes);
    Ok((bytes_to_consume, newline_offset.is_some()))
}

/// Records why JSON parsing left a frame unchanged, including the parse error.
/// For example, call `log_frame_deserialization_failure(&error, "ctr")` after
/// parsing an incomplete object fails. A subscriber admitting this module's
/// debug events receives the failure message and display-formatted `error`
/// field plus the `container_id` field.
fn log_frame_deserialization_failure(error: &serde_json::Error, container_id: &str) {
    tracing::debug!(
        container_id = %container_id,
        error = %error,
        "ACP frame JSON deserialization failed; forwarding unchanged"
    );
}

/// Records an unchanged frame whose message has no blocked capabilities.
/// For example, call `log_unmaskable_frame("ctr")` for a `session/new`
/// request. A subscriber admitting this module's debug events receives the
/// unchanged-frame message plus the `container_id` field, with no error field.
fn log_unmaskable_frame(container_id: &str) {
    tracing::debug!(
        container_id = %container_id,
        "ACP frame is not a maskable initialize request; forwarding unchanged"
    );
}

/// Records why serialization left a frame unchanged, including the error.
/// For example, call `log_frame_serialization_failure(&error, "ctr")` after
/// JSON serialization fails. A subscriber admitting this module's debug events
/// receives the failure message and display-formatted `error` field plus the
/// `container_id` field.
pub(super) fn log_frame_serialization_failure(error: &serde_json::Error, container_id: &str) {
    tracing::debug!(
        container_id = %container_id,
        error = %error,
        "ACP frame JSON serialization failed after masking; forwarding unchanged"
    );
}
