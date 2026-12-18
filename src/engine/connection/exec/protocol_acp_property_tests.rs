//! Property tests for the ACP first-frame boundary and reader contract.
//!
//! Generates frame lengths around `MAX_FIRST_FRAME_BYTES`, newline positions,
//! and arbitrary chunk splits to check byte preservation, boundary outcomes,
//! and the single-counter invariant.

use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use proptest::prelude::*;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::engine::connection::exec::acp_helpers::{
    MAX_FIRST_FRAME_BYTES, forward_initial_acp_frame_async,
};
use crate::engine::connection::exec::acp_mask::mask_acp_initialize_frame;
use crate::engine::connection::exec::acp_metrics::{
    InitialFrameOutcome, record_initial_frame_outcome,
};
use crate::engine::connection::exec::acp_test_support::{
    RecordingWriter, TEST_CONTAINER_ID, with_recorded_metrics,
};
use crate::github::test_support::RecordingMetrics;

/// Async reader that yields pre-chunked data and then reports EOF.
struct ChunkedReader {
    chunks: VecDeque<Vec<u8>>,
}

impl ChunkedReader {
    fn new(chunks: Vec<Vec<u8>>) -> Self {
        Self {
            chunks: VecDeque::from(chunks),
        }
    }

    fn fill_next_chunk(&mut self, buf: &mut tokio::io::ReadBuf<'_>) -> io::Result<()> {
        loop {
            let Some(chunk) = self.chunks.pop_front() else {
                return Ok(());
            };
            if chunk.is_empty() {
                continue;
            }
            let take = chunk.len().min(buf.remaining());
            let Some(prefix) = chunk.get(..take) else {
                return Err(io::Error::other(
                    "chunked reader slice exceeded available bytes",
                ));
            };
            buf.put_slice(prefix);
            if let Some(rest) = chunk.get(take..) {
                self.chunks.push_front(rest.to_vec());
            }
            return Ok(());
        }
    }
}

impl AsyncRead for ChunkedReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(self.fill_next_chunk(buf))
    }
}

/// Poll a future that is expected to complete without suspension.
fn poll_ready<F: std::future::Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    let mut pinned = std::pin::pin!(future);
    match pinned.as_mut().poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("chunked property reader should never suspend"),
    }
}

/// Split `bytes` into chunks using generated sizes, appending any remainder.
fn split_chunks(bytes: &[u8], sizes: &[usize]) -> Vec<Vec<u8>> {
    let mut chunks = Vec::new();
    let mut cursor = 0;
    for size in sizes {
        if cursor >= bytes.len() {
            break;
        }
        let end = cursor.saturating_add(*size).min(bytes.len());
        if let Some(chunk) = bytes.get(cursor..end) {
            chunks.push(chunk.to_vec());
        }
        cursor = end;
    }
    if cursor < bytes.len()
        && let Some(rest) = bytes.get(cursor..)
    {
        chunks.push(rest.to_vec());
    }
    chunks
}

/// Run the direct initial-frame path and capture forwarded bytes and metrics.
fn run_plan(bytes: &[u8], chunk_sizes: &[usize]) -> (io::Result<()>, Vec<u8>, RecordingMetrics) {
    let reader = ChunkedReader::new(split_chunks(bytes, chunk_sizes));
    let mut buffered_stdin = tokio::io::BufReader::with_capacity(1024, reader);
    let writer = RecordingWriter::new();
    let forwarded = writer.clone();
    let mut container_input: Pin<Box<dyn AsyncWrite + Send>> = Box::pin(writer);
    let recorder = RecordingMetrics::default();
    let result = poll_ready(with_recorded_metrics(
        async {
            forward_initial_acp_frame_async(
                &mut buffered_stdin,
                &mut container_input,
                TEST_CONTAINER_ID,
                record_initial_frame_outcome,
            )
            .await
        },
        recorder.clone(),
    ));
    (result, forwarded.snapshot(), recorder)
}

/// Return the bounded outcome label of a single recorded counter event.
fn recorded_outcome(recorder: &RecordingMetrics) -> Option<String> {
    let events = recorder.events();
    let first = events.first()?;
    first
        .labels
        .iter()
        .find(|(key, _)| key == "outcome")
        .map(|(_, value)| value.clone())
}

fn build_frame(length: usize, newline_at: Option<usize>) -> Vec<u8> {
    let mut bytes = vec![b'x'; length];
    if let Some(position) = newline_at
        && let Some(slot) = bytes.get_mut(position)
    {
        *slot = b'\n';
    }
    bytes
}

proptest! {
    #[test]
    fn first_frame_boundary_matches_outcome_and_preserves_bytes(
        length in 0_usize..=MAX_FIRST_FRAME_BYTES + 32,
        has_newline in any::<bool>(),
        newline_selector in any::<prop::sample::Index>(),
        chunk_sizes in prop::collection::vec(1_usize..=1024, 1..=8),
    ) {
        let newline_at = if has_newline && length > 0 {
            Some(newline_selector.index(length))
        } else {
            None
        };
        let bytes = build_frame(length, newline_at);
        let newline_within_limit =
            newline_at.filter(|position| *position < MAX_FIRST_FRAME_BYTES);
        let expected_masked_frame = newline_within_limit
            .and_then(|position| bytes.get(..=position))
            .map(mask_acp_initialize_frame);
        let fallback_outcome = if bytes.len() >= MAX_FIRST_FRAME_BYTES {
            InitialFrameOutcome::Oversized
        } else {
            InitialFrameOutcome::EofBeforeNewline
        };
        let expected_outcome = expected_masked_frame
            .as_ref()
            .map_or(fallback_outcome, |decision| decision.outcome);
        let (result, forwarded, recorder) = run_plan(&bytes, &chunk_sizes);

        prop_assert!(result.is_ok(), "forwarding should succeed: {result:?}");
        prop_assert_eq!(recorder.events().len(), 1, "exactly one counter event per frame");
        prop_assert_eq!(
            recorded_outcome(&recorder),
            Some(String::from(expected_outcome.label()))
        );
        prop_assert_eq!(
            expected_outcome == InitialFrameOutcome::Oversized,
            newline_within_limit.is_none() && length >= MAX_FIRST_FRAME_BYTES,
            "oversized must hold exactly when the limit is reached without a newline"
        );

        match expected_outcome {
            InitialFrameOutcome::Oversized => {
                let expected = bytes
                    .get(..MAX_FIRST_FRAME_BYTES)
                    .ok_or_else(|| TestCaseError::fail("oversized frame slice missing"))?;
                prop_assert_eq!(forwarded.as_slice(), expected);
            }
            InitialFrameOutcome::EofBeforeNewline => {
                prop_assert_eq!(forwarded, bytes);
            }
            InitialFrameOutcome::Masked => {
                let decision = expected_masked_frame
                    .ok_or_else(|| TestCaseError::fail("masked outcome needs a frame"))?;
                prop_assert_eq!(forwarded, decision.bytes);
            }
            InitialFrameOutcome::NotMaskable
            | InitialFrameOutcome::DeserializationFailed => {
                let position = newline_within_limit
                    .ok_or_else(|| TestCaseError::fail("unchanged outcome needs a newline"))?;
                let expected = bytes
                    .get(..=position)
                    .ok_or_else(|| TestCaseError::fail("unchanged frame slice missing"))?;
                prop_assert_eq!(forwarded.as_slice(), expected);
            }
            InitialFrameOutcome::SerializationFailed => {
                prop_assert!(false, "default serializer cannot fail");
            }
        }
    }
}

proptest! {
    #[test]
    fn non_maskable_json_frames_forward_unchanged_under_chunking(
        trailing_len in 0_usize..=MAX_FIRST_FRAME_BYTES + 32,
        chunk_sizes in prop::collection::vec(1_usize..=1024, 1..=8),
    ) {
        let mut bytes = super::session_new_bytes();
        let frame_len = bytes.len() + 1;
        bytes.push(b'\n');
        bytes.extend(std::iter::repeat_n(b'y', trailing_len));
        let expected_frame = bytes
            .get(..frame_len)
            .ok_or_else(|| TestCaseError::fail("expected frame slice missing"))?
            .to_vec();
        let (result, forwarded, recorder) = run_plan(&bytes, &chunk_sizes);

        prop_assert!(result.is_ok(), "forwarding should succeed: {result:?}");
        prop_assert_eq!(forwarded, expected_frame);
        prop_assert_eq!(recorder.events().len(), 1, "exactly one counter event per frame");
        prop_assert_eq!(
            recorded_outcome(&recorder),
            Some(String::from(InitialFrameOutcome::NotMaskable.label()))
        );
    }
}

proptest! {
    #[test]
    fn maskable_initialize_frames_forward_masked_bytes_under_chunking(
        line_ending in prop::sample::select(vec!["\n", "\r\n"]),
        chunk_sizes in prop::collection::vec(1_usize..=1024, 1..=8),
    ) {
        let bytes = super::initialize_frame(line_ending)
            .map_err(|error| TestCaseError::fail(error.to_string()))?;
        let expected = mask_acp_initialize_frame(&bytes);
        prop_assert_eq!(expected.outcome, InitialFrameOutcome::Masked);
        let (result, forwarded, recorder) = run_plan(&bytes, &chunk_sizes);

        prop_assert!(result.is_ok(), "forwarding should succeed: {result:?}");
        prop_assert_eq!(forwarded, expected.bytes);
        prop_assert_eq!(recorder.events().len(), 1, "exactly one counter event per frame");
        prop_assert_eq!(
            recorded_outcome(&recorder),
            Some(String::from(InitialFrameOutcome::Masked.label()))
        );
    }
}
